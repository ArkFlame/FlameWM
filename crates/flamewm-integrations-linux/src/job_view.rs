//! KDE KIO `JobViewServer` adapter. Progress is keyed by the caller's unique bus owner and
//! server-issued object path; no progress is inferred from notification hints.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::time::Duration;

use dbus::arg::messageitem::MessageItem;
use dbus::strings::ErrorName;
use dbus::{Message, MessageType};
use flamewm_api::panels::{PanelsSnapshot, TaskProgress, TaskProgressEntry};
use flamewm_api::{DesktopAppId, ErrorCode, FlameError, FlameResult};
use flamewm_dbus_reactor::{BusKind, BusPump, BusWatch, MessageDisposition};

use crate::name_policy::{request_name_owned, session_name_request_policy};

pub const JOB_VIEW_SERVICE: &str = "org.kde.JobViewServer";
pub const KUISERVER_SERVICE: &str = "org.kde.kuiserver";
pub const JOB_VIEW_PATH: &str = "/JobViewServer";
pub const JOB_VIEW_SERVER_INTERFACE: &str = "org.kde.JobViewServer";
pub const JOB_VIEW_SERVER_V2_INTERFACE: &str = "org.kde.JobViewServerV2";
pub const JOB_VIEW_V2_INTERFACE: &str = "org.kde.JobViewV2";
pub const JOB_VIEW_V3_INTERFACE: &str = "org.kde.JobViewV3";

const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_INTERFACE: &str = "org.freedesktop.DBus";
const NAME_OWNER_CHANGED: &str = "NameOwnerChanged";
const MAX_JOBS: usize = 256;
const MAX_DESKTOP_ENTRY_BYTES: usize = 255;
const JOB_PATH_PREFIX: &str = "/org/kde/notificationmanager/jobs/JobView_";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobViewProviderState {
    Disconnected,
    Unavailable,
    Started,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JobProgress {
    percent: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct JobView {
    owner: String,
    app_id: Option<DesktopAppId>,
    progress: JobProgress,
    suspended: bool,
}

/// Event-driven implementation of KDE's `JobView` server side. It declines ownership when another
/// desktop already provides either well-known name, and never queues behind it. When `FlameWM` is the
/// session desktop it replaces a stale owner instead of giving up.
pub struct KioJobViewProvider {
    pump: BusPump,
    jobs: BTreeMap<String, JobView>,
    next_job_id: u64,
    state: JobViewProviderState,
    owner_match_added: bool,
    changed: bool,
}

impl KioJobViewProvider {
    pub fn connect() -> FlameResult<Self> {
        Ok(Self {
            pump: BusPump::connect(BusKind::Session)?,
            jobs: BTreeMap::new(),
            next_job_id: 1,
            state: JobViewProviderState::Disconnected,
            owner_match_added: false,
            changed: false,
        })
    }

    /// Returns `false` when another desktop owns either KDE job-view name and cannot be replaced.
    /// On a `FlameWM` session a stale owner is replaced; the name-owner watch then retries an
    /// unavailable provider when that owner disappears.
    pub fn start(&mut self) -> FlameResult<bool> {
        if self.state == JobViewProviderState::Started {
            return Ok(true);
        }
        if !self.owner_match_added {
            self.add_owner_match()?;
            self.owner_match_added = true;
        }
        let flags = session_name_request_policy().flags();
        if !request_name(&self.pump, JOB_VIEW_SERVICE, flags)? {
            self.state = JobViewProviderState::Unavailable;
            return Ok(false);
        }
        if !request_name(&self.pump, KUISERVER_SERVICE, flags)? {
            release_name(&self.pump, JOB_VIEW_SERVICE)?;
            self.state = JobViewProviderState::Unavailable;
            return Ok(false);
        }
        self.state = JobViewProviderState::Started;
        Ok(true)
    }

    pub fn stop(&mut self) -> FlameResult<()> {
        let owned = self.state == JobViewProviderState::Started;
        self.state = JobViewProviderState::Disconnected;
        self.changed |= !self.jobs.is_empty();
        self.jobs.clear();
        if !owned {
            return Ok(());
        }
        let first = release_name(&self.pump, KUISERVER_SERVICE);
        let second = release_name(&self.pump, JOB_VIEW_SERVICE);
        first.and(second)
    }

    #[must_use]
    pub const fn state(&self) -> JobViewProviderState {
        self.state
    }

    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.pump.watch_or_quiet()
    }

    /// Processes one bounded reactor turn. Job updates are accepted only from the unique bus
    /// connection that requested the corresponding object path.
    pub fn on_ready(&mut self) -> FlameResult<usize> {
        let mut changed = false;
        let mut name_freed = false;
        let started = self.state == JobViewProviderState::Started;
        let pump = &self.pump;
        let jobs = &mut self.jobs;
        let next_job_id = &mut self.next_job_id;
        let count = pump.on_ready(|message| {
            handle_message(
                message,
                started,
                jobs,
                next_job_id,
                &mut changed,
                &mut name_freed,
            )
        })?;
        self.changed |= changed;
        if name_freed && self.state == JobViewProviderState::Unavailable {
            // A stale owner released one of our names. Retrying keeps the shell useful without
            // stealing a name from a desktop that still owns it (the name request may reply 3).
            if let Err(error) = self.start() {
                eprintln!("flamewm-integrations: KIO job view retry failed: {error}");
            }
        }
        Ok(count)
    }

    /// Maps active jobs onto task entries only when desktop identity selects exactly one entry.
    /// Jobs without a valid percentage keep that app's aggregate indeterminate and hidden.
    #[must_use]
    pub fn task_progress(&self, panels: &PanelsSnapshot) -> Vec<TaskProgressEntry> {
        task_progress_for_jobs(&self.jobs, panels)
    }

    /// Whether the most recent reactor turn changed visible task progress.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    fn add_owner_match(&self) -> FlameResult<()> {
        let rule = "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'";
        let call = Message::new_method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "AddMatch")
            .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
            .append1(rule);
        let reply = self.pump.send_with_reply(call, Duration::from_secs(2))?;
        if reply.msg_type() == MessageType::Error {
            return Err(FlameError::unavailable("cannot watch D-Bus owner changes"));
        }
        Ok(())
    }
}

/// KIO job client for `FlameWM` apps that publish transfer progress to the shell's provider.
///
/// Calls block on `BusPump::call`; do not use this from a reactor callback.
/// A missing provider is reported as a typed [`FlameError`], never a panic.
pub struct KioJobClient {
    /// The reactor-owned connection: blocking calls go through `BusPump::call`, never through a
    /// raw `dbus::blocking::Connection`, so every bus connection stays watch-tracked.
    pump: BusPump,
}

impl KioJobClient {
    /// Opens a private session-bus connection.
    ///
    /// # Errors
    /// Returns `Unavailable` when the session bus cannot be reached.
    pub fn connect() -> FlameResult<Self> {
        let pump = BusPump::connect(BusKind::Session)?;
        Ok(Self { pump })
    }

    /// Requests a job object path from `org.kde.JobViewServer.requestView(s)`.
    ///
    /// # Errors
    /// Returns `InvalidArgument` for a bad desktop-entry id, `NotFound` when the provider is not
    /// running, or a bus/protocol error.
    pub fn request_view(&self, desktop_entry: &str) -> FlameResult<String> {
        let entry = validate_desktop_entry(desktop_entry)?;
        let call = Message::new_method_call(
            JOB_VIEW_SERVICE,
            JOB_VIEW_PATH,
            JOB_VIEW_SERVER_INTERFACE,
            "requestView",
        )
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
        .append1(entry);
        let reply = self
            .raw_call(call)
            .map_err(|error| map_bus_error("KIO requestView", error))?;
        let path: dbus::Path<'_> = reply
            .read1()
            .map_err(|error| FlameError::invalid(format!("KIO requestView reply: {error}")))?;
        Ok(path.to_string())
    }

    /// Sets a job's percentage, clamped to KIO's 0..=100 range. Tries `JobViewV3` first and falls
    /// back to `JobViewV2` when the installed provider does not implement the newer interface.
    ///
    /// # Errors
    /// Returns `InvalidArgument` for a bad job path, or a bus/protocol error.
    pub fn set_percent(&self, path: &str, percent: u8) -> FlameResult<()> {
        let path = validate_job_path(path)?;
        let percent = clamp_percent(percent);
        let call = job_call(
            path,
            JOB_VIEW_V3_INTERFACE,
            "setPercent",
            Some(u32::from(percent)),
        )?;
        match self.raw_call(call) {
            Ok(_) => Ok(()),
            Err(error) if is_missing_method(&error) => {
                let call = job_call(
                    path,
                    JOB_VIEW_V2_INTERFACE,
                    "setPercent",
                    Some(u32::from(percent)),
                )?;
                self.raw_call(call)
                    .map(|_| ())
                    .map_err(|error| map_bus_error("KIO JobViewV2.setPercent", error))
            }
            Err(error) => Err(map_bus_error("KIO JobViewV3.setPercent", error)),
        }
    }

    /// Terminates a job on `JobViewV3`, falling back to `JobViewV2`.
    ///
    /// # Errors
    /// Returns `InvalidArgument` for a bad job path, or a bus/protocol error.
    pub fn terminate(&self, path: &str) -> FlameResult<()> {
        let path = validate_job_path(path)?;
        let call = job_call(path, JOB_VIEW_V3_INTERFACE, "terminate", None)?;
        match self.raw_call(call) {
            Ok(_) => Ok(()),
            Err(error) if is_missing_method(&error) => {
                let call = job_call(path, JOB_VIEW_V2_INTERFACE, "terminate", None)?;
                self.raw_call(call)
                    .map(|_| ())
                    .map_err(|error| map_bus_error("KIO JobViewV2.terminate", error))
            }
            Err(error) => Err(map_bus_error("KIO JobViewV3.terminate", error)),
        }
    }

    fn raw_call(&self, call: Message) -> Result<Message, dbus::Error> {
        self.pump.call(call, Duration::from_secs(2))
    }
}

/// Clamps a percentage into KIO's `0..=100` range instead of sending a value the provider rejects.
#[must_use]
pub const fn clamp_percent(percent: u8) -> u8 {
    if percent > 100 { 100 } else { percent }
}

fn validate_desktop_entry(value: &str) -> FlameResult<&str> {
    if value.is_empty() {
        return Err(FlameError::invalid("KIO desktop entry is empty"));
    }
    if value.len() > MAX_DESKTOP_ENTRY_BYTES {
        return Err(FlameError::invalid(format!(
            "KIO desktop entry exceeds {MAX_DESKTOP_ENTRY_BYTES} bytes"
        )));
    }
    if value.chars().any(char::is_control) || value.contains('/') {
        return Err(FlameError::invalid(
            "KIO desktop entry must be a plain desktop-file id",
        ));
    }
    Ok(value)
}

fn validate_job_path(path: &str) -> FlameResult<&str> {
    dbus::Path::new(path)
        .map_err(|error| FlameError::invalid(format!("KIO job object path: {error}")))?;
    Ok(path)
}

fn job_call(path: &str, interface: &str, member: &str, arg: Option<u32>) -> FlameResult<Message> {
    let call = Message::new_method_call(JOB_VIEW_SERVICE, path, interface, member)
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?;
    Ok(match arg {
        Some(percent) => call.append1(percent),
        None => call,
    })
}

fn is_missing_method(error: &dbus::Error) -> bool {
    matches!(
        error.name(),
        Some(
            "org.freedesktop.DBus.Error.UnknownMethod"
                | "org.freedesktop.DBus.Error.UnknownObject"
                | "org.freedesktop.DBus.Error.UnknownInterface"
        )
    )
}

fn map_bus_error(context: &str, error: dbus::Error) -> FlameError {
    let code = match error.name() {
        Some("org.freedesktop.DBus.Error.ServiceUnknown") => ErrorCode::NotFound,
        Some(
            "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.DBus.Error.UnknownObject"
            | "org.freedesktop.DBus.Error.UnknownInterface",
        ) => ErrorCode::Unsupported,
        Some("org.freedesktop.DBus.Error.Timeout" | "org.freedesktop.DBus.Error.NoReply") => {
            ErrorCode::Timeout
        }
        _ => ErrorCode::Unavailable,
    };
    FlameError::new(code, format!("{context}: {error}"))
}

fn task_progress_for_jobs(
    jobs: &BTreeMap<String, JobView>,
    panels: &PanelsSnapshot,
) -> Vec<TaskProgressEntry> {
    let mut grouped: BTreeMap<DesktopAppId, (u64, u64, bool)> = BTreeMap::new();
    for job in jobs.values() {
        let Some(app_id) = &job.app_id else {
            continue;
        };
        let aggregate = grouped.entry(app_id.clone()).or_default();
        match job.progress.percent {
            Some(percent) => {
                aggregate.0 += u64::from(percent);
                aggregate.1 += 1;
            }
            None => aggregate.2 = true,
        }
    }

    grouped
        .into_iter()
        .filter_map(|(app_id, (sum, count, indeterminate))| {
            if count == 0 || indeterminate {
                return None;
            }
            let mut matching = panels.tasks.iter().filter(|task| task.app_id == app_id);
            let task = matching.next()?;
            if matching.next().is_some() {
                return None;
            }
            Some(TaskProgressEntry {
                task_id: task.id.clone(),
                progress: TaskProgress::new((sum / count) as u8)?,
            })
        })
        .collect()
}

fn handle_message(
    message: &Message,
    started: bool,
    jobs: &mut BTreeMap<String, JobView>,
    next_job_id: &mut u64,
    changed: &mut bool,
    name_freed: &mut bool,
) -> MessageDisposition {
    // Only the bus daemon may report a name leaving; a peer can unicast the same header.
    if message.msg_type() == MessageType::Signal
        && flamewm_dbus_reactor::sent_by_bus_daemon(message)
        && message.interface().is_some_and(|v| v == DBUS_INTERFACE)
        && message.member().is_some_and(|v| v == NAME_OWNER_CHANGED)
        && message.path().is_some_and(|v| v == DBUS_PATH)
    {
        if let [
            MessageItem::Str(name),
            MessageItem::Str(old_owner),
            MessageItem::Str(new_owner),
        ] = message.get_items().as_slice()
        {
            if new_owner.is_empty() {
                let before = jobs.len();
                jobs.retain(|_, job| job.owner != *old_owner);
                *changed |= jobs.len() != before;
            }
            if (name == JOB_VIEW_SERVICE || name == KUISERVER_SERVICE) && new_owner.is_empty() {
                let before = jobs.len();
                jobs.clear();
                *changed |= before != 0;
                *name_freed = true;
            }
        }
        return MessageDisposition::Handled;
    }
    if message.msg_type() != MessageType::MethodCall {
        return MessageDisposition::Unhandled;
    }

    let path = message
        .path()
        .map(|value| value.to_string())
        .unwrap_or_default();
    let interface = message
        .interface()
        .map(|value| value.to_string())
        .unwrap_or_default();
    let member = message
        .member()
        .map(|value| value.to_string())
        .unwrap_or_default();

    if path == JOB_VIEW_PATH
        && (interface == JOB_VIEW_SERVER_INTERFACE || interface == JOB_VIEW_SERVER_V2_INTERFACE)
        && member == "requestView"
    {
        if message.get_no_reply() {
            return MessageDisposition::Handled;
        }
        if !started {
            return error_reply(
                message,
                "org.freedesktop.DBus.Error.ServiceUnknown",
                "KIO JobView is unavailable",
            );
        }
        return request_view(message, &interface, jobs, next_job_id, changed);
    }

    if path.starts_with(JOB_PATH_PREFIX) {
        return update_job(message, &path, &interface, &member, jobs, changed);
    }
    MessageDisposition::Unhandled
}

fn request_view(
    message: &Message,
    interface: &str,
    jobs: &mut BTreeMap<String, JobView>,
    next_job_id: &mut u64,
    changed: &mut bool,
) -> MessageDisposition {
    if jobs.len() >= MAX_JOBS {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.LimitsExceeded",
            "too many active KIO jobs",
        );
    }
    let Some(owner) = message.sender().map(|value| value.to_string()) else {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.AccessDenied",
            "KIO job has no sender identity",
        );
    };
    if !owner.starts_with(':') {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.AccessDenied",
            "KIO job sender is not a unique bus owner",
        );
    }
    let items = message.get_items();
    let Ok(app_id) = request_app_id(interface, &items) else {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "invalid KIO requestView arguments",
        );
    };
    let Some(id) = allocate_job_id(jobs, next_job_id) else {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.LimitsExceeded",
            "KIO job identifiers exhausted",
        );
    };
    let path = format!("{JOB_PATH_PREFIX}{id}");
    jobs.insert(
        path.clone(),
        JobView {
            owner,
            app_id,
            progress: JobProgress { percent: None },
            suspended: false,
        },
    );
    *changed = true;
    let Ok(path) = dbus::Path::new(path) else {
        jobs.remove(&format!(
            "{JOB_PATH_PREFIX}{}",
            next_job_id.saturating_sub(1)
        ));
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.Failed",
            "could not allocate KIO job path",
        );
    };
    MessageDisposition::Reply(message.method_return().append1(path))
}

fn request_app_id(interface: &str, items: &[MessageItem]) -> Result<Option<DesktopAppId>, ()> {
    match (interface, items) {
        (
            JOB_VIEW_SERVER_V2_INTERFACE,
            [
                MessageItem::Str(entry),
                MessageItem::Int32(_),
                MessageItem::Dict(_),
            ],
        ) => Ok(desktop_app_id(entry)),
        (
            JOB_VIEW_SERVER_INTERFACE,
            [
                MessageItem::Str(_),
                MessageItem::Str(_),
                MessageItem::Int32(_),
            ],
        ) => Ok(None),
        _ => Err(()),
    }
}

fn update_job(
    message: &Message,
    path: &str,
    interface: &str,
    member: &str,
    jobs: &mut BTreeMap<String, JobView>,
    changed: &mut bool,
) -> MessageDisposition {
    let Some(sender) = message.sender().map(|value| value.to_string()) else {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.AccessDenied",
            "KIO update has no sender identity",
        );
    };
    let Some(job) = jobs.get(path) else {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.UnknownObject",
            "KIO job no longer exists",
        );
    };
    if job.owner != sender {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.AccessDenied",
            "KIO job belongs to another bus owner",
        );
    }

    let items = message.get_items();
    let outcome = {
        let Some(job) = jobs.get_mut(path) else {
            return error_reply(
                message,
                "org.freedesktop.DBus.Error.UnknownObject",
                "KIO job no longer exists",
            );
        };
        apply_job_update(job, interface, member, &items)
    };
    match outcome {
        Ok(JobUpdate::Terminated) => {
            jobs.remove(path);
            *changed = true;
            MessageDisposition::Handled
        }
        Ok(JobUpdate::Changed) => {
            *changed = true;
            MessageDisposition::Handled
        }
        Ok(JobUpdate::Unchanged) => MessageDisposition::Handled,
        Ok(JobUpdate::DescriptionFieldResult) => {
            if message.get_no_reply() {
                MessageDisposition::Handled
            } else {
                MessageDisposition::Reply(message.method_return().append1(false))
            }
        }
        Err(JobUpdateError::Malformed) => error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "invalid KIO JobView arguments",
        ),
        Err(JobUpdateError::UnknownMethod) => error_reply(
            message,
            "org.freedesktop.DBus.Error.UnknownMethod",
            "unsupported KIO JobView method",
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobUpdate {
    Unchanged,
    Changed,
    Terminated,
    DescriptionFieldResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobUpdateError {
    Malformed,
    UnknownMethod,
}

fn apply_job_update(
    job: &mut JobView,
    interface: &str,
    member: &str,
    items: &[MessageItem],
) -> Result<JobUpdate, JobUpdateError> {
    let malformed = || JobUpdateError::Malformed;
    match (interface, member) {
        (JOB_VIEW_V3_INTERFACE, "terminate") => match items {
            [
                MessageItem::UInt32(_),
                MessageItem::Str(_),
                MessageItem::Dict(_),
            ] => Ok(JobUpdate::Terminated),
            _ => Err(malformed()),
        },
        (JOB_VIEW_V2_INTERFACE, "terminate") => match items {
            [MessageItem::Str(_)] => Ok(JobUpdate::Terminated),
            _ => Err(malformed()),
        },
        (JOB_VIEW_V3_INTERFACE, "update") => {
            let Ok((percent, suspended)) = parse_v3_update(items) else {
                let changed = job.progress.percent.take().is_some();
                return if changed {
                    Ok(JobUpdate::Changed)
                } else {
                    Err(malformed())
                };
            };
            let mut changed = false;
            if let Some(percent) = percent {
                changed |= job.progress.percent != percent;
                job.progress.percent = percent;
            }
            if let Some(suspended) = suspended {
                changed |= job.suspended != suspended;
                job.suspended = suspended;
            }
            Ok(if changed {
                JobUpdate::Changed
            } else {
                JobUpdate::Unchanged
            })
        }
        (JOB_VIEW_V2_INTERFACE, "setPercent") => match items {
            [MessageItem::UInt32(value)] => {
                let percent = (*value <= 100).then_some(*value as u8);
                let changed = job.progress.percent != percent;
                job.progress.percent = percent;
                Ok(if changed {
                    JobUpdate::Changed
                } else {
                    JobUpdate::Unchanged
                })
            }
            _ => Err(malformed()),
        },
        (JOB_VIEW_V2_INTERFACE, "setSuspended") => match items {
            [MessageItem::Bool(suspended)] => {
                let changed = job.suspended != *suspended;
                job.suspended = *suspended;
                Ok(if changed {
                    JobUpdate::Changed
                } else {
                    JobUpdate::Unchanged
                })
            }
            _ => Err(malformed()),
        },
        (JOB_VIEW_V2_INTERFACE, "setTotalAmount" | "setProcessedAmount") => match items {
            [MessageItem::UInt64(_), MessageItem::Str(_)] => Ok(JobUpdate::Unchanged),
            _ => Err(malformed()),
        },
        (JOB_VIEW_V2_INTERFACE, "setSpeed") => match items {
            [MessageItem::UInt64(_)] => Ok(JobUpdate::Unchanged),
            _ => Err(malformed()),
        },
        (JOB_VIEW_V2_INTERFACE, "setInfoMessage") => match items {
            [MessageItem::Str(_)] => Ok(JobUpdate::Unchanged),
            _ => Err(malformed()),
        },
        (JOB_VIEW_V2_INTERFACE, "setDescriptionField") => match items {
            [
                MessageItem::UInt32(_),
                MessageItem::Str(_),
                MessageItem::Str(_),
            ] => Ok(JobUpdate::DescriptionFieldResult),
            _ => Err(malformed()),
        },
        (JOB_VIEW_V2_INTERFACE, "clearDescriptionField" | "setError") => match items {
            [MessageItem::UInt32(_)] => Ok(JobUpdate::Unchanged),
            _ => Err(malformed()),
        },
        (JOB_VIEW_V2_INTERFACE, "setDestUrl") => match items {
            [MessageItem::Variant(_)] => Ok(JobUpdate::Unchanged),
            _ => Err(malformed()),
        },
        _ => Err(JobUpdateError::UnknownMethod),
    }
}

#[allow(clippy::option_option)]
fn parse_v3_update(items: &[MessageItem]) -> Result<(Option<Option<u8>>, Option<bool>), ()> {
    let [MessageItem::Dict(properties)] = items else {
        return Err(());
    };
    let mut percent = None;
    let mut suspended = None;
    for (key, value) in properties.clone().into_vec() {
        let MessageItem::Str(key) = key else {
            return Err(());
        };
        match key.as_str() {
            "percent" => match unwrap_variant(value) {
                MessageItem::UInt32(value) if value <= 100 => percent = Some(Some(value as u8)),
                MessageItem::UInt32(_) => percent = Some(None),
                _ => return Err(()),
            },
            "suspended" => match unwrap_variant(value) {
                MessageItem::Bool(value) => suspended = Some(value),
                _ => return Err(()),
            },
            _ => {}
        }
    }
    Ok((percent, suspended))
}

fn desktop_app_id(value: &str) -> Option<DesktopAppId> {
    (!value.is_empty()
        && value.len() <= MAX_DESKTOP_ENTRY_BYTES
        && !value.starts_with('.')
        && !value.ends_with(".desktop")
        && value
            .chars()
            .all(|c| !c.is_control() && c != '/' && c != '\\'))
    .then(|| DesktopAppId::new(value))
}

fn allocate_job_id(jobs: &BTreeMap<String, JobView>, next: &mut u64) -> Option<u64> {
    for _ in 0..=jobs.len() {
        let id = *next;
        *next = next.checked_add(1)?;
        if !jobs.contains_key(&format!("{JOB_PATH_PREFIX}{id}")) {
            return Some(id);
        }
    }
    None
}

fn unwrap_variant(item: MessageItem) -> MessageItem {
    match item {
        MessageItem::Variant(value) => unwrap_variant(*value),
        item => item,
    }
}

fn error_reply(message: &Message, name: &str, text: &str) -> MessageDisposition {
    if message.get_no_reply() {
        return MessageDisposition::Handled;
    }
    let Ok(name) = ErrorName::new(name) else {
        return MessageDisposition::Handled;
    };
    let Ok(text) = CString::new(text) else {
        return MessageDisposition::Handled;
    };
    MessageDisposition::Reply(message.error(&name, &text))
}

fn request_name(pump: &BusPump, name: &str, flags: u32) -> FlameResult<bool> {
    let call = Message::new_method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "RequestName")
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
        .append2(name.to_owned(), flags);
    let reply = pump.send_with_reply(call, Duration::from_secs(2))?;
    if reply.msg_type() == MessageType::Error {
        return Err(FlameError::unavailable("D-Bus name request failed"));
    }
    match reply.read1::<u32>() {
        Ok(reply) => Ok(request_name_owned(reply)),
        Err(error) => Err(FlameError::invalid(format!(
            "D-Bus name request reply is invalid: {error}"
        ))),
    }
}

fn release_name(pump: &BusPump, name: &str) -> FlameResult<()> {
    let call = Message::new_method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "ReleaseName")
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
        .append1(name.to_owned());
    let reply = pump.send_with_reply(call, Duration::from_secs(2))?;
    if reply.msg_type() == MessageType::Error {
        return Err(FlameError::unavailable("D-Bus name release failed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::panels::{TaskEntry, TaskEntryKind};
    use flamewm_api::{TaskEntryId, WindowRef};

    fn job(app_id: Option<&str>, percent: Option<u8>) -> JobView {
        JobView {
            owner: ":1.42".to_owned(),
            app_id: app_id.map(DesktopAppId::new),
            progress: JobProgress { percent },
            suspended: false,
        }
    }

    fn task(app_id: &str, id: u64) -> TaskEntry {
        let window = WindowRef::new(id, 1);
        TaskEntry {
            id: TaskEntryId::window(window),
            app_id: DesktopAppId::new(app_id),
            kind: TaskEntryKind::Window { window },
            order_index: id as usize,
        }
    }

    fn panels(tasks: Vec<TaskEntry>) -> PanelsSnapshot {
        PanelsSnapshot {
            revision: 1,
            panels: Vec::new(),
            tasks,
            pinned_apps: Vec::new(),
        }
    }

    #[test]
    #[allow(clippy::assert_is_empty)]
    fn task_progress_averages_jobs_and_suppresses_unknown_or_ambiguous_identity() {
        let mut jobs = BTreeMap::new();
        jobs.insert("/job/1".to_owned(), job(Some("org.kde.dolphin"), Some(20)));
        jobs.insert("/job/2".to_owned(), job(Some("org.kde.dolphin"), Some(80)));
        let one_task = panels(vec![task("org.kde.dolphin", 1)]);
        let progress = task_progress_for_jobs(&jobs, &one_task);
        assert_eq!(progress.len(), 1);
        assert_eq!(progress[0].progress.percent(), 50);

        jobs.insert("/job/3".to_owned(), job(Some("org.kde.dolphin"), None));
        assert_eq!(task_progress_for_jobs(&jobs, &one_task).len(), 0);
        jobs.remove("/job/3");
        assert!(
            task_progress_for_jobs(
                &jobs,
                &panels(vec![task("org.kde.dolphin", 1), task("org.kde.dolphin", 2)])
            )
            .is_empty()
        );
        jobs.insert("/job/3".to_owned(), job(None, Some(40)));
        assert_eq!(task_progress_for_jobs(&jobs, &one_task).len(), 1);
    }

    #[test]
    fn kf6_desktop_entry_identity_is_strict_and_v1_display_names_are_not_identity() {
        assert_eq!(
            desktop_app_id("org.kde.dolphin"),
            Some(DesktopAppId::new("org.kde.dolphin"))
        );
        assert_eq!(desktop_app_id("../dolphin"), None);
        assert_eq!(desktop_app_id("org.kde.dolphin.desktop"), None);
        let items = [
            MessageItem::Str("Dolphin".to_owned()),
            MessageItem::Str("folder".to_owned()),
            MessageItem::Int32(0),
        ];
        assert_eq!(request_app_id(JOB_VIEW_SERVER_INTERFACE, &items), Ok(None));
    }

    #[test]
    fn kf6_jobview_v3_updates_percent_and_suspend_state_and_clears_on_termination() {
        let mut job = job(Some("org.kde.dolphin"), None);
        let update = MessageItem::from_dict(
            [
                Ok::<_, ()>(("percent".to_owned(), MessageItem::UInt32(67))),
                Ok(("suspended".to_owned(), MessageItem::Bool(true))),
            ]
            .into_iter(),
        );
        let MessageItem::Dict(_) = update.as_ref().unwrap() else {
            panic!("request update should be a dict");
        };
        assert_eq!(
            apply_job_update(
                &mut job,
                JOB_VIEW_V3_INTERFACE,
                "update",
                &[update.unwrap()]
            ),
            Ok(JobUpdate::Changed)
        );
        assert_eq!(job.progress.percent, Some(67));
        assert!(job.suspended);

        assert_eq!(
            apply_job_update(
                &mut job,
                JOB_VIEW_V3_INTERFACE,
                "terminate",
                &[
                    MessageItem::UInt32(0),
                    MessageItem::Str(String::new()),
                    MessageItem::from_dict(std::iter::empty::<Result<(String, MessageItem), ()>>())
                        .unwrap()
                ],
            ),
            Ok(JobUpdate::Terminated)
        );
    }

    #[test]
    fn malformed_percent_clears_progress_and_v2_suspend_resume_is_stateful() {
        let mut job = job(Some("org.kde.dolphin"), Some(42));
        assert_eq!(
            apply_job_update(
                &mut job,
                JOB_VIEW_V2_INTERFACE,
                "setPercent",
                &[MessageItem::UInt32(101)]
            ),
            Ok(JobUpdate::Changed)
        );
        assert_eq!(job.progress.percent, None);
        assert_eq!(
            apply_job_update(
                &mut job,
                JOB_VIEW_V2_INTERFACE,
                "setSuspended",
                &[MessageItem::Bool(true)]
            ),
            Ok(JobUpdate::Changed)
        );
        assert!(job.suspended);
        assert_eq!(
            apply_job_update(
                &mut job,
                JOB_VIEW_V2_INTERFACE,
                "setSuspended",
                &[MessageItem::Bool(false)]
            ),
            Ok(JobUpdate::Changed)
        );
        assert!(!job.suspended);
    }

    #[test]
    fn client_validates_the_desktop_entry_without_a_bus() {
        assert_eq!(
            validate_desktop_entry("org.kde.dolphin.desktop"),
            Ok("org.kde.dolphin.desktop")
        );
        assert_eq!(
            validate_desktop_entry("").err().map(|error| error.code),
            Some(ErrorCode::InvalidArgument)
        );
        assert_eq!(
            validate_desktop_entry(&"x".repeat(MAX_DESKTOP_ENTRY_BYTES + 1))
                .err()
                .map(|error| error.code),
            Some(ErrorCode::InvalidArgument)
        );
        for bad in ["a/b.desktop", "a\nb.desktop", "a\0b.desktop"] {
            assert!(
                validate_desktop_entry(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn client_clamps_percent_and_validates_job_paths() {
        assert_eq!(clamp_percent(0), 0);
        assert_eq!(clamp_percent(42), 42);
        assert_eq!(clamp_percent(100), 100);
        assert_eq!(clamp_percent(101), 100);
        assert_eq!(clamp_percent(u8::MAX), 100);
        assert_eq!(
            validate_job_path("/org/kde/notificationmanager/jobs/JobView_1"),
            Ok("/org/kde/notificationmanager/jobs/JobView_1")
        );
        assert!(validate_job_path("not/a/path").is_err());
    }

    #[test]
    fn client_builds_job_calls_with_the_right_interface_and_argument() {
        let percent = job_call(
            "/JobViewServer/1",
            JOB_VIEW_V3_INTERFACE,
            "setPercent",
            Some(42),
        )
        .expect("call");
        assert_eq!(
            percent.member().map(|v| v.to_string()).as_deref(),
            Some("setPercent")
        );
        assert_eq!(
            percent.interface().map(|v| v.to_string()).as_deref(),
            Some(JOB_VIEW_V3_INTERFACE)
        );
        let percent_items = percent.get_items();
        assert_eq!(percent_items.len(), 1);
        assert_eq!(percent_items[0], MessageItem::UInt32(42));
        let terminate =
            job_call("/JobViewServer/1", JOB_VIEW_V2_INTERFACE, "terminate", None).expect("call");
        assert_eq!(terminate.get_items(), [] as [MessageItem; 0]);
        assert_eq!(
            terminate.interface().map(|v| v.to_string()).as_deref(),
            Some(JOB_VIEW_V2_INTERFACE)
        );
    }

    #[test]
    fn job_paths_are_monotonic_and_owner_bound() {
        let mut jobs = BTreeMap::new();
        let first = allocate_job_id(&jobs, &mut 1).unwrap();
        jobs.insert(
            format!("{JOB_PATH_PREFIX}{first}"),
            job(Some("org.kde.dolphin"), Some(1)),
        );
        let mut next = first + 1;
        assert_eq!(allocate_job_id(&jobs, &mut next), Some(2));
        assert_eq!(
            jobs.get(&format!("{JOB_PATH_PREFIX}{first}"))
                .unwrap()
                .owner,
            ":1.42"
        );
    }
}
