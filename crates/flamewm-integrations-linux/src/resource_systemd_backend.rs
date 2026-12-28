//! Submit/poll [`ResourceBackend`] over the systemd user manager on the session bus.
//!
//! Every operation is one nonblocking D-Bus call, correlated by reply serial or by the manager's
//! `JobRemoved` signal. `poll` drives the connection and expires overdue operations; a bus error
//! fails everything in flight and arms a bounded reconnect.

use std::fmt::Write as _;

use dbus::arg::{PropMap, RefArg, Variant};
use dbus::{Message, MessageType, Path};
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_dbus_reactor::{BusKind, BusPump, BusWatch, DormantWatch, MessageDisposition};
use flamewm_integrations_core::dispatcher::MAX_DISPATCH_PER_TURN;

use crate::mpris::retry_delay;
use crate::resource_backend::{
    BackendError, Capabilities, Completion, MAX_IN_FLIGHT, Op, Outcome, OwnedUnit, Reason,
    ResourceBackend, SYSTEMD_QUOTA_MIN_VERSION, Ticket, UnitId, UnitProps, Unsupported,
};
use crate::resource_systemd::{
    JobRemoved, Prop, UnitCpuProps, get_property_message, parse_cpu_props, parse_job_removed,
    set_unit_properties_message, start_transient_scope_message, validate_scope_name,
};

const SERVICE: &str = "org.freedesktop.systemd1";
const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER_INTERFACE: &str = "org.freedesktop.systemd1.Manager";
const UNIT_PATH_PREFIX: &str = "/org/freedesktop/systemd1/unit/";
const UNIT_INTERFACE: &str = "org.freedesktop.systemd1.Unit";
/// Systemd's error for a unit it has not loaded.
const NO_SUCH_UNIT: &str = "org.freedesktop.systemd1.NoSuchUnit";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const CGROUP_CONTROLLERS: &str = "/sys/fs/cgroup/cgroup.controllers";
const OP_TIMEOUT_MS: u64 = 5_000;
/// Systemd reports an unset cgroup property as `UINT64_MAX`.
const UNSET_U64: u64 = u64::MAX;
const FAILED: Outcome = Outcome::Failed(Reason::Unavailable);

/// Systemd-backed resource backend with a bounded in-flight table.
pub struct SystemdResourceBackend {
    pump: Option<BusPump>,
    dormant: DormantWatch,
    failures: u32,
    retry_at_ms: Option<u64>,
    now_ms: u64,
    next_ticket: u32,
    in_flight: Vec<InFlight>,
    completed: Vec<Completion>,
    early_jobs: Vec<JobRemoved>,
    /// Set when the last bus drain stopped at its dispatch bound with messages possibly still queued,
    /// so `poll` must run again without waiting for descriptor readiness.
    backlog: bool,
    systemd_version: CachedSystemdVersion,
}

/// The last manager version probe result.
enum CachedSystemdVersion {
    /// No probe reply has been recorded yet.
    Unprobed,
    /// A probe reply arrived without a usable version string.
    Unavailable,
    /// A probe reply reported this version.
    Known(String),
}

/// One submitted operation awaiting a reply or a job completion.
struct InFlight {
    ticket: Ticket,
    serial: Option<u32>,
    deadline_ms: Option<u64>,
    stage: Stage,
}

/// What the next reply or signal for an operation means.
enum Stage {
    Probe,
    Start { unit: UnitId },
    AwaitJob { unit: UnitId, job: String },
    Read { unit: UnitId, created: bool },
    Mutate,
}

/// Shape of the reply body a stage expects; decoded from the wire in the reactor closure.
#[derive(Clone, Copy)]
enum Kind {
    Version,
    Job,
    Unit,
    Empty,
}

impl Stage {
    const fn kind(&self) -> Kind {
        match self {
            Self::Probe => Kind::Version,
            Self::Start { .. } => Kind::Job,
            Self::Read { .. } => Kind::Unit,
            Self::AwaitJob { .. } | Self::Mutate => Kind::Empty,
        }
    }
}

/// Owned reply payload decoded from the wire.
enum Payload {
    Empty,
    /// The read named a unit the manager does not hold.
    Missing,
    Version(Option<String>),
    Job(Option<String>),
    Unit(UnitRead),
}

/// Raw unit properties read with `GetAll` on the unit object.
struct UnitRead {
    cpu: UnitCpuProps,
    control_group: Option<String>,
}

/// One decoded reply or manager signal from a single reactor turn.
enum Event {
    Reply {
        serial: u32,
        ok: bool,
        payload: Payload,
    },
    Job(JobRemoved),
}

impl SystemdResourceBackend {
    /// Connects to the session bus; an absent bus is retried from `poll` on bounded backoff.
    pub fn connect() -> FlameResult<Self> {
        let mut backend = Self {
            pump: None,
            dormant: DormantWatch::new()?,
            failures: 0,
            retry_at_ms: None,
            now_ms: 0,
            next_ticket: 0,
            in_flight: Vec::new(),
            completed: Vec::new(),
            early_jobs: Vec::new(),
            backlog: false,
            systemd_version: CachedSystemdVersion::Unprobed,
        };
        backend.try_connect(0);
        Ok(backend)
    }

    /// Fd the reactor should poll; the dormant socketpair stands in while the bus is absent.
    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.dormant.watch(self.pump.as_ref())
    }

    fn try_connect(&mut self, now_ms: u64) {
        self.retry_at_ms = None;
        let connected =
            BusPump::connect(BusKind::Session).and_then(|pump| subscribe(&pump).map(|()| pump));
        match connected {
            Ok(pump) => {
                self.pump = Some(pump);
                self.failures = 0;
            }
            Err(_) => self.schedule_retry(now_ms),
        }
    }

    fn schedule_retry(&mut self, now_ms: u64) {
        self.failures = self.failures.saturating_add(1);
        let delay = u64::try_from(retry_delay(self.failures).as_millis()).unwrap_or(u64::MAX);
        self.retry_at_ms = Some(now_ms.saturating_add(delay));
    }

    /// Drops the connection and fails every in-flight operation as unavailable.
    fn lose_bus(&mut self) {
        if self.pump.take().is_none() {
            return;
        }
        // The replacement bus connection may reach a restarted manager with a different version.
        self.systemd_version = CachedSystemdVersion::Unprobed;
        self.early_jobs.clear();
        for entry in self.in_flight.drain(..) {
            self.completed.push(Completion {
                ticket: entry.ticket,
                result: FAILED,
            });
        }
        self.schedule_retry(self.now_ms);
    }

    fn build(op: Op<'_>) -> Result<(Message, Stage), Outcome> {
        let built = match op {
            Op::Probe { .. } => (
                get_property_message(MANAGER_PATH, MANAGER_INTERFACE, "Version")
                    .map_err(|_| FAILED)?,
                Stage::Probe,
            ),
            Op::ReadUnit { unit, .. } => {
                validate_scope_name(unit.as_str()).map_err(|_| FAILED)?;
                let message = get_all(&unit).map_err(|_| FAILED)?;
                (
                    message,
                    Stage::Read {
                        unit,
                        created: false,
                    },
                )
            }
            Op::CreateOwnedScope { name, pids, .. } => {
                let message =
                    start_transient_scope_message(name.as_str(), &pids).map_err(|_| FAILED)?;
                (message, Stage::Start { unit: name })
            }
            Op::SetWeight { unit, weight, .. } => {
                (set_props(unit, &[Prop::CpuWeight(weight)])?, Stage::Mutate)
            }
            Op::ClearWeight { unit, .. } => {
                (set_props(unit, &[Prop::ClearCpuWeight])?, Stage::Mutate)
            }
            Op::SetQuota {
                quota_gate,
                unit,
                per_second_usec,
                ..
            } => {
                if !quota_gate.is_enabled() {
                    return Err(FAILED);
                }
                (
                    set_props(unit, &[Prop::CpuQuotaPerSecUsec(per_second_usec)])?,
                    Stage::Mutate,
                )
            }
            Op::RestoreWeight { unit, weight, .. } => {
                let prop = weight.map_or(Prop::ClearCpuWeight, Prop::CpuWeight);
                (set_props(unit, &[prop])?, Stage::Mutate)
            }
            Op::RestoreQuota {
                unit,
                per_second_usec,
                ..
            } => {
                let prop = per_second_usec.map_or(Prop::ClearCpuQuota, Prop::CpuQuotaPerSecUsec);
                (set_props(unit, &[prop])?, Stage::Mutate)
            }
        };
        Ok(built)
    }

    /// Sends `message` and records the operation; a send failure completes it as unavailable.
    fn dispatch(
        &mut self,
        ticket: Ticket,
        deadline_ms: Option<u64>,
        message: Message,
        stage: Stage,
    ) {
        let sent = self
            .pump
            .as_ref()
            .ok_or(FAILED)
            .and_then(|pump| pump.send(message).map_err(|_| FAILED));
        match sent {
            Ok(serial) => self.in_flight.push(InFlight {
                ticket,
                serial: Some(serial),
                deadline_ms,
                stage,
            }),
            Err(result) => {
                // A failed send means the connection is gone; `lose_bus` is a no-op when absent.
                self.lose_bus();
                self.finish(ticket, result);
            }
        }
    }

    fn finish(&mut self, ticket: Ticket, result: Outcome) {
        self.completed.push(Completion { ticket, result });
    }

    fn drain_bus(&mut self) {
        self.backlog = false;
        let Some(pump) = self.pump.as_ref() else {
            return;
        };
        let expect: Vec<(u32, Kind)> = self
            .in_flight
            .iter()
            .filter_map(|entry| entry.serial.map(|serial| (serial, entry.stage.kind())))
            .collect();
        let mut events = Vec::new();
        let outcome = pump.on_ready(|message| {
            if let Some(job) = parse_job_removed(message) {
                events.push(Event::Job(job));
                return MessageDisposition::Handled;
            }
            let Some(serial) = message.get_reply_serial() else {
                return MessageDisposition::Unhandled;
            };
            let ok = message.msg_type() != MessageType::Error;
            let payload = match expect.iter().find(|(s, _)| *s == serial) {
                Some((_, kind)) if ok => decode(*kind, message),
                Some((_, Kind::Unit)) if is_missing_unit(message) => Payload::Missing,
                _ => Payload::Empty,
            };
            events.push(Event::Reply {
                serial,
                ok,
                payload,
            });
            MessageDisposition::Handled
        });
        let lost = outcome.is_err() || !pump.is_connected();
        self.backlog = matches!(outcome, Ok(visited) if visited >= MAX_DISPATCH_PER_TURN);
        for event in events {
            match event {
                Event::Job(job) => self.on_job(job),
                Event::Reply {
                    serial,
                    ok,
                    payload,
                } => self.on_reply(serial, ok, payload),
            }
        }
        if lost {
            self.lose_bus();
        }
    }

    fn on_reply(&mut self, serial: u32, ok: bool, payload: Payload) {
        let Some(index) = self
            .in_flight
            .iter()
            .position(|entry| entry.serial == Some(serial))
        else {
            return;
        };
        let InFlight {
            ticket,
            deadline_ms,
            stage,
            ..
        } = self.in_flight.swap_remove(index);
        match (stage, ok, payload) {
            (Stage::Start { unit }, true, Payload::Job(Some(job))) => {
                self.await_job(ticket, deadline_ms, unit, job);
            }
            (Stage::Probe, true, Payload::Version(version)) => {
                self.systemd_version = match &version {
                    Some(version) => CachedSystemdVersion::Known(version.clone()),
                    None => CachedSystemdVersion::Unavailable,
                };
                self.finish(ticket, Outcome::Capabilities(capabilities(version)));
            }
            (
                Stage::Read {
                    unit,
                    created: false,
                },
                true,
                Payload::Unit(read),
            ) => {
                self.finish(ticket, Outcome::UnitProps(read.into_props(unit)));
            }
            (Stage::Mutate, true, _) => self.finish(ticket, Outcome::Applied),
            (Stage::Read { .. }, false, Payload::Missing) => {
                self.finish(ticket, Outcome::Failed(Reason::NoSuchUnit));
            }
            (
                Stage::Read {
                    unit,
                    created: true,
                },
                true,
                Payload::Unit(read),
            ) => {
                let outcome = match read.control_group {
                    Some(group) if !group.is_empty() => {
                        Outcome::Created(OwnedUnit::new(unit, group))
                    }
                    _ => FAILED,
                };
                self.finish(ticket, outcome);
            }
            _ => self.finish(ticket, FAILED),
        }
    }

    fn await_job(&mut self, ticket: Ticket, deadline_ms: Option<u64>, unit: UnitId, job: String) {
        if let Some(index) = self.early_jobs.iter().position(|early| early.job == job) {
            let early = self.early_jobs.swap_remove(index);
            self.finish_job(ticket, deadline_ms, unit, &early.result);
        } else {
            self.in_flight.push(InFlight {
                ticket,
                serial: None,
                deadline_ms,
                stage: Stage::AwaitJob { unit, job },
            });
        }
    }

    fn on_job(&mut self, job: JobRemoved) {
        let Some(index) = self.in_flight.iter().position(
            |entry| matches!(&entry.stage, Stage::AwaitJob { job: path, .. } if *path == job.job),
        ) else {
            // Signals can beat the StartTransientUnit reply; keep them only while a start is pending.
            let start_pending = self
                .in_flight
                .iter()
                .any(|entry| matches!(entry.stage, Stage::Start { .. }));
            if start_pending && self.early_jobs.len() < MAX_IN_FLIGHT {
                self.early_jobs.push(job);
            }
            return;
        };
        let InFlight {
            ticket,
            deadline_ms,
            stage,
            ..
        } = self.in_flight.swap_remove(index);
        if let Stage::AwaitJob { unit, .. } = stage {
            self.finish_job(ticket, deadline_ms, unit, &job.result);
        }
    }

    fn finish_job(&mut self, ticket: Ticket, deadline_ms: Option<u64>, unit: UnitId, result: &str) {
        if result != "done" {
            self.finish(ticket, FAILED);
            return;
        }
        match get_all(&unit) {
            Ok(message) => self.dispatch(
                ticket,
                deadline_ms,
                message,
                Stage::Read {
                    unit,
                    created: true,
                },
            ),
            Err(_) => self.finish(ticket, FAILED),
        }
    }

    /// Reconnects when the armed retry is due, then drains replies and expires overdue operations.
    fn turn(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
        if self.pump.is_none() && self.retry_at_ms.is_some_and(|at| now_ms >= at) {
            self.try_connect(now_ms);
        }
        self.drain_bus();
        for entry in &mut self.in_flight {
            entry
                .deadline_ms
                .get_or_insert(now_ms.saturating_add(OP_TIMEOUT_MS));
        }
        let (expired, live): (Vec<InFlight>, Vec<InFlight>) = std::mem::take(&mut self.in_flight)
            .into_iter()
            .partition(|entry| entry.deadline_ms.is_some_and(|at| at <= now_ms));
        self.in_flight = live;
        for entry in expired {
            self.finish(entry.ticket, FAILED);
        }
        if self.in_flight.is_empty() {
            self.early_jobs.clear();
        }
    }
}

impl ResourceBackend for SystemdResourceBackend {
    fn submit(&mut self, op: Op<'_>) -> Result<Ticket, BackendError> {
        if self.in_flight.len() + self.completed.len() >= MAX_IN_FLIGHT {
            return Err(BackendError::Busy);
        }
        let ticket = Ticket(self.next_ticket);
        self.next_ticket = self.next_ticket.wrapping_add(1);
        if matches!(&op, Op::Probe { .. }) {
            match &self.systemd_version {
                CachedSystemdVersion::Unprobed => {}
                CachedSystemdVersion::Unavailable => {
                    self.finish(ticket, Outcome::Capabilities(capabilities(None)));
                    return Ok(ticket);
                }
                CachedSystemdVersion::Known(version) => {
                    self.finish(
                        ticket,
                        Outcome::Capabilities(capabilities(Some(version.clone()))),
                    );
                    return Ok(ticket);
                }
            }
        }
        if matches!(&op, Op::SetQuota { .. } | Op::RestoreQuota { .. }) {
            let version = match &self.systemd_version {
                CachedSystemdVersion::Known(version) => leading_number(version),
                CachedSystemdVersion::Unprobed | CachedSystemdVersion::Unavailable => None,
            };
            match version {
                Some(major) if major >= SYSTEMD_QUOTA_MIN_VERSION => {}
                Some(_) => {
                    self.finish(
                        ticket,
                        Outcome::Unsupported(Unsupported::SystemdQuotaVersion),
                    );
                    return Ok(ticket);
                }
                None => {
                    self.finish(ticket, FAILED);
                    return Ok(ticket);
                }
            }
        }
        match Self::build(op) {
            Ok((message, stage)) => self.dispatch(ticket, None, message, stage),
            Err(result) => self.finish(ticket, result),
        }
        Ok(ticket)
    }

    fn poll(&mut self, now_ms: u64) -> Vec<Completion> {
        self.turn(now_ms);
        std::mem::take(&mut self.completed)
    }

    fn wait_source(&self) -> Option<BusWatch> {
        Some(self.watch())
    }

    fn next_deadline_ms(&self) -> Option<u64> {
        if self.backlog {
            return Some(self.now_ms);
        }
        // A reconnect is armed only while no bus is held; a held bus must not report a stale retry.
        let retry = if self.pump.is_none() {
            self.retry_at_ms
        } else {
            None
        };
        self.in_flight.iter().fold(retry, |earliest, entry| {
            // An operation without a deadline gets one on the next turn, so that turn is due now.
            let at = entry.deadline_ms.unwrap_or(self.now_ms);
            Some(earliest.map_or(at, |current| current.min(at)))
        })
    }
}

impl UnitRead {
    fn into_props(self, unit: UnitId) -> UnitProps {
        UnitProps {
            unit,
            control_group: self.control_group,
            cpu_weight: known(self.cpu.cpu_weight),
            cpu_quota_per_second: self.cpu.cpu_quota_per_sec_usec,
        }
    }
}

fn known(raw: Option<u64>) -> Option<u64> {
    raw.filter(|value| *value != UNSET_U64)
}

fn subscribe(pump: &BusPump) -> FlameResult<()> {
    let manager = Message::new_method_call(SERVICE, MANAGER_PATH, MANAGER_INTERFACE, "Subscribe")
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?;
    let rule = format!(
        "type='signal',sender='{SERVICE}',interface='{MANAGER_INTERFACE}',member='JobRemoved',path='{MANAGER_PATH}'"
    );
    let add_match = Message::new_method_call(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "AddMatch",
    )
    .map(|message| message.append1(rule))
    .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?;
    pump.send(manager)?;
    pump.send(add_match)?;
    Ok(())
}

fn set_props(unit: &OwnedUnit, props: &[Prop]) -> Result<Message, Outcome> {
    set_unit_properties_message(unit.unit().as_str(), props).map_err(|_| FAILED)
}

/// Builds the `GetAll(org.freedesktop.systemd1.Unit)` call on a unit's object path.
fn get_all(unit: &UnitId) -> Result<Message, String> {
    let path = unit_object_path(unit.as_str());
    Message::new_method_call(SERVICE, path.as_str(), PROPERTIES_INTERFACE, "GetAll")
        .map(|message| message.append1(UNIT_INTERFACE))
}

/// Escapes a unit name into its object path the way systemd does: every byte outside `[A-Za-z0-9]`
/// becomes `_XX` in uppercase hex.
fn unit_object_path(name: &str) -> String {
    let mut path = String::from(UNIT_PATH_PREFIX);
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() {
            path.push(char::from(byte));
        } else {
            let _ = write!(path, "_{byte:02X}");
        }
    }
    path
}

fn decode(kind: Kind, message: &Message) -> Payload {
    match kind {
        Kind::Version => Payload::Version(
            message
                .read1::<Variant<Box<dyn RefArg>>>()
                .ok()
                .and_then(|value| value.0.as_str().map(str::to_owned)),
        ),
        Kind::Job => Payload::Job(message.read1::<Path>().ok().map(|path| path.to_string())),
        Kind::Unit => message.read1::<PropMap>().map_or(Payload::Empty, |props| {
            Payload::Unit(UnitRead {
                cpu: parse_cpu_props(&props),
                control_group: control_group(&props),
            })
        }),
        Kind::Empty => Payload::Empty,
    }
}

/// Reports whether an error reply says the named unit does not exist. Any other error, including
/// the bus's `UnknownObject`, is an ordinary failure.
fn is_missing_unit(message: &Message) -> bool {
    let Ok(mut reply) = message.duplicate() else {
        return false;
    };
    reply
        .as_result()
        .err()
        .is_some_and(|error| error.name() == Some(NO_SUCH_UNIT))
}

fn control_group(props: &PropMap) -> Option<String> {
    props
        .get("ControlGroup")
        .and_then(|value| value.0.as_str())
        .map(str::to_owned)
}

/// Reads the manager version and whether the unified hierarchy advertises `cpu`.
fn capabilities(version: Option<String>) -> Capabilities {
    let controllers = std::fs::read_to_string(CGROUP_CONTROLLERS).ok();
    let cgroup_v2 = controllers
        .as_ref()
        .map_or(Err(Unsupported::BackendUnavailable), |_| Ok(()));
    let delegated_cpu = controllers
        .as_deref()
        .filter(|text| text.split_whitespace().any(|name| name == "cpu"))
        .map_or(Err(Unsupported::BackendUnavailable), |_| Ok(()));
    Capabilities {
        manager: Ok(()),
        cgroup_v2,
        delegated_cpu,
        systemd_version: version,
    }
}

/// Parses the leading decimal digits of a systemd version such as `256.5-1ubuntu1`.
fn leading_number(text: &str) -> Option<u64> {
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}
