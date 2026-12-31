//! `UPower` `DisplayDevice` source and CPU-usage sampling for the battery menu.
//!
//! The system-bus connection is fail-soft: when `UPower` or the system bus is absent the provider
//! publishes `ServiceAvailability::Unavailable`. The integration can still use its sysfs cache.

use std::time::{Duration, Instant};

use dbus::arg::messageitem::MessageItem;
use dbus::{Message, MessageType};
use flamewm_api::system::{PowerSnapshot, PowerState, ServiceAvailability};
use flamewm_api::{FlameError, FlameResult};
use flamewm_dbus_reactor::{BusKind, BusPump, BusWatch, DormantWatch, MessageDisposition};

use crate::mpris::retry_delay;

pub const UPOWER_SERVICE: &str = "org.freedesktop.UPower";
pub const UPOWER_DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
pub const UPOWER_DEVICE_INTERFACE: &str = "org.freedesktop.UPower.Device";
/// The daemon object: unlike the display device, it carries the lid switch state.
pub const UPOWER_ROOT: &str = "/org/freedesktop/UPower";
pub const UPOWER_INTERFACE: &str = "org.freedesktop.UPower";
/// Bool property of the daemon object: true while the lid is shut.
pub const LID_IS_CLOSED: &str = "LidIsClosed";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const PROPERTIES_CHANGED: &str = "PropertiesChanged";
const GET_ALL: &str = "GetAll";
const GET: &str = "Get";
/// A reply that takes longer than this is treated as lost: its pending serial is dropped so the
/// next read can go out instead of wedging. Applies to `GetAll` and to the lid `Get`.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const PROC_STAT: &str = "/proc/stat";

/// Maps `UPower` `State`: 1/5 charging, 2/6 discharging, 3 empty, 4 fully charged.
/// Pending charge/discharge states retain their expected energy-flow direction.
#[must_use]
pub fn power_state_from_upower(value: u32) -> PowerState {
    match value {
        1 | 5 => PowerState::Charging,
        2 | 6 => PowerState::Discharging,
        3 => PowerState::Empty,
        4 => PowerState::Full,
        _ => PowerState::Unknown,
    }
}

fn is_flow_state(state: PowerState) -> bool {
    matches!(state, PowerState::Charging | PowerState::Discharging)
}

/// Battery energy flow in integer milliwatts. Only a finite, positive `EnergyRate` while charging or
/// discharging is reported; zero, negative, non-finite, or other states yield `None`. Rates above
/// 1000 W are treated as unknown rather than saturated: no battery approaches that, so a larger
/// value is a daemon bug and would otherwise render as an absurd watts figure.
#[must_use]
pub fn power_rate_mw(state: PowerState, watts: f64) -> Option<u32> {
    if !is_flow_state(state) || !watts.is_finite() || watts <= 0.0 {
        return None;
    }
    let mw = (watts * 1000.0).round();
    (mw <= 1_000_000.0).then_some(mw as u32)
}

/// Rounds a `UPower` percentage to 0..=100; NaN is treated as 0.
#[must_use]
pub fn clamp_percent(value: f64) -> u8 {
    if value.is_nan() {
        return 0;
    }
    // Clamped to 0..=100 before the cast, so the conversion is exact.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let percent = value.clamp(0.0, 100.0).round() as u8;
    percent
}

/// Only the aggregate display device represents the system battery. Peripheral batteries
/// (for example `hidpp_battery_*` mice) live under their own object paths and are ignored.
#[must_use]
pub fn is_system_power_source(object_path: &str) -> bool {
    object_path == UPOWER_DISPLAY_DEVICE
}

/// Cumulative `/proc/stat` CPU counters: `busy` excludes idle and iowait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTicks {
    pub busy: u64,
    pub total: u64,
}

/// Parses the aggregate `cpu` line. Fields are user, nice, system, idle, iowait, irq, softirq,
/// steal; `guest` fields are already counted in user and nice, so they are excluded.
#[must_use]
pub fn parse_cpu_ticks(line: &str) -> Option<CpuTicks> {
    let mut fields = line.split_whitespace();
    if fields.next()? != "cpu" {
        return None;
    }
    let mut total = 0_u64;
    let mut count = 0;
    let mut idle = 0_u64;
    for field in fields.take(8) {
        let value = field.parse::<u64>().ok()?;
        total = total.checked_add(value)?;
        if count == 3 || count == 4 {
            idle = idle.checked_add(value)?;
        }
        count += 1;
    }
    if count < 8 {
        return None;
    }
    Some(CpuTicks {
        busy: total.saturating_sub(idle),
        total,
    })
}

/// Busy percentage between two counter reads. The first sample and any counter regression
/// (wrap or reset) yield `None` and restart the baseline; an empty interval yields `None`.
#[must_use]
pub fn cpu_percent(previous: Option<CpuTicks>, next: CpuTicks) -> Option<u8> {
    let previous = previous?;
    let busy = next.busy.checked_sub(previous.busy)?;
    let total = next.total.checked_sub(previous.total)?;
    if total == 0 {
        return None;
    }
    let percent = busy.saturating_mul(100).saturating_add(total / 2) / total;
    Some(u8::try_from(percent.min(100)).unwrap_or(100))
}

/// Holds the last counter read so each menu tick yields a delta against the previous one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CpuSampler {
    previous: Option<CpuTicks>,
}

impl CpuSampler {
    /// Records `next` as the new baseline and returns the busy percentage since the last read.
    pub fn sample(&mut self, next: CpuTicks) -> Option<u8> {
        let percent = cpu_percent(self.previous, next);
        self.previous = Some(next);
        percent
    }

    pub fn reset(&mut self) {
        self.previous = None;
    }
}

/// Stack buffer for the first `/proc/stat` line. The aggregate `cpu` line is under 200 bytes even
/// with every counter a current kernel reports, so a line that does not end inside this buffer is
/// rejected rather than parsed from a truncated counter.
const PROC_STAT_LINE_CAP: usize = 512;

/// Reads the aggregate CPU counters from `/proc/stat`. Runs once per battery-menu sample, so it
/// reads the first line into a stack buffer instead of a heap `BufReader`.
#[must_use]
pub fn read_cpu_ticks() -> Option<CpuTicks> {
    use std::io::{ErrorKind, Read};

    let mut file = std::fs::File::open(PROC_STAT).ok()?;
    let mut buf = [0_u8; PROC_STAT_LINE_CAP];
    let mut filled = 0;
    let line_end = loop {
        if let Some(end) = buf[..filled].iter().position(|&byte| byte == b'\n') {
            break end;
        }
        if filled == buf.len() {
            return None;
        }
        match file.read(&mut buf[filled..]) {
            Ok(0) => break filled,
            Ok(count) => filled += count,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    };
    parse_cpu_ticks(std::str::from_utf8(&buf[..line_end]).ok()?)
}

enum Event {
    Reply {
        serial: u32,
        is_error: bool,
        items: Vec<MessageItem>,
    },
    Changed {
        items: Vec<MessageItem>,
    },
    /// `PropertiesChanged` on the `UPower` daemon object: the lid switch is the only property the
    /// window manager consumes from it.
    LidChanged {
        items: Vec<MessageItem>,
    },
    /// `NameOwnerChanged` for `UPower` itself: `new_owner` empty means the
    /// daemon went away, non-empty means it (re)appeared on the bus.
    OwnerChanged {
        name: String,
        new_owner: String,
    },
}

/// Single owner of the `GetAll` request lifecycle.
///
/// Replaces the four independent flags (`pending_get_all`, its generation
/// guard, its send time and `refresh_needed`) with explicit states. `Ready`
/// means a read is wanted but not sent; `Pending` also records a refresh that
/// arrived while the read was outstanding, so a reply can never swallow it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestState {
    /// Nothing in flight and nothing wanted.
    Idle,
    /// A read is wanted; the next `flush_refresh` sends it.
    Ready,
    /// A `GetAll` is in flight.
    Pending {
        serial: u32,
        generation: u64,
        since: std::time::Instant,
        /// A refresh request arrived while this read was outstanding.
        refresh_after: bool,
    },
}

impl RequestState {
    /// Records a refresh request without dropping an in-flight read.
    fn request_refresh(&mut self) {
        *self = match *self {
            Self::Idle | Self::Ready => Self::Ready,
            Self::Pending {
                serial,
                generation,
                since,
                ..
            } => Self::Pending {
                serial,
                generation,
                since,
                refresh_after: true,
            },
        };
    }

    /// Releases the in-flight slot, keeping any queued refresh intent.
    fn settle(&mut self) {
        *self = match *self {
            Self::Pending {
                refresh_after: true,
                ..
            } => Self::Ready,
            Self::Pending { .. } => Self::Idle,
            state => state,
        };
    }
}

/// Fail-soft `UPower` `DisplayDevice` provider on the system bus.
pub struct PowerProvider {
    pump: Option<BusPump>,
    dormant: DormantWatch,
    request: RequestState,
    snapshot: PowerSnapshot,
    cpu: CpuSampler,
    menu_open: bool,
    started: bool,
    /// Bumped only when `snapshot` content changes. Read via [`Self::revision`].
    revision: u64,
    generation: u64,
    /// Last `LidIsClosed` read or signalled from the daemon object; `None` until one arrives.
    lid_closed: Option<bool>,
    /// Serial and send time of the outstanding `Get("LidIsClosed")`, so its reply is not taken for
    /// the battery `GetAll` reply, and so a lost reply can be abandoned.
    lid_request: Option<(u32, Instant)>,
    /// Failed system-bus connects since the last success; drives the backoff.
    failures: u32,
    /// Next reconnect attempt, armed only while `started` and the bus is absent.
    retry_at: Option<Instant>,
}

impl PowerProvider {
    /// An unreachable system bus or absent `UPower` degrades to `Unavailable`; only socketpair
    /// creation failure is an error.
    pub fn connect() -> FlameResult<Self> {
        let dormant = DormantWatch::new()?;
        let pump = BusPump::connect(BusKind::System).ok();
        let snapshot = PowerSnapshot {
            available: if pump.is_some() {
                ServiceAvailability::Unknown
            } else {
                ServiceAvailability::Unavailable
            },
            ..PowerSnapshot::default()
        };
        let failures = u32::from(pump.is_none());
        Ok(Self {
            pump,
            dormant,
            request: RequestState::Idle,
            snapshot,
            cpu: CpuSampler::default(),
            menu_open: false,
            started: false,
            revision: 0,
            generation: 0,
            lid_closed: None,
            lid_request: None,
            failures,
            retry_at: None,
        })
    }

    /// Counter of published-state changes. Equal values mean `snapshot()` is unchanged.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// The single write point for the published `UPower` snapshot. Bumps the revision only when
    /// the content differs. Returns whether it changed.
    fn publish(&mut self, next: PowerSnapshot) -> bool {
        if next == self.snapshot {
            return false;
        }
        self.snapshot = next;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Subscribes to `DisplayDevice` property changes and requests one full property read.
    /// Send failures degrade to `Unavailable` instead of failing the desktop; an absent bus arms a
    /// reconnect on the backoff rather than giving up for the rest of the session.
    pub fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        if self.pump.is_none() {
            // `connect()` already counted the failed attempt; the first retry waits one floor.
            self.retry_at = Some(Instant::now() + retry_delay(self.failures.max(1)));
            return;
        }
        self.attach(Instant::now());
    }

    /// Installs the match rules on the live connection, then requests the battery and lid state.
    /// A refused rule or a dead send drops the connection and arms the backoff.
    fn attach(&mut self, now: Instant) {
        let Some(pump) = self.pump.as_ref() else {
            return;
        };
        let rule = format!(
            "type='signal',sender='{UPOWER_SERVICE}',interface='{PROPERTIES_INTERFACE}',path='{UPOWER_DISPLAY_DEVICE}',member='{PROPERTIES_CHANGED}'"
        );
        let subscribed = Message::new_method_call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "AddMatch",
        )
        .is_ok_and(|message| pump.send(message.append1(rule)).is_ok());
        // Owner changes drive restart recovery: without this rule a UPower
        // restart is only noticed at the next property change. Failure to
        // subscribe degrades to the pre-existing behaviour (no recovery).
        let owner_rule = format!(
            "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{UPOWER_SERVICE}'"
        );
        let _ = Message::new_method_call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "AddMatch",
        )
        .map(|message| pump.send(message.append1(owner_rule)));
        // The lid switch is a property of the daemon object, not of the display device: without
        // this rule a lid close would only be noticed at the next battery change.
        let lid_rule = format!(
            "type='signal',sender='{UPOWER_SERVICE}',interface='{PROPERTIES_INTERFACE}',path='{UPOWER_ROOT}',member='{PROPERTIES_CHANGED}'"
        );
        let lid_subscribed = Message::new_method_call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "AddMatch",
        )
        .is_ok_and(|message| pump.send(message.append1(lid_rule)).is_ok());
        if !subscribed {
            // A connection that refuses the match rule delivers no signals: drop it so the watch
            // falls back to the silent dormant fd instead of waking the reactor on a dead subscription.
            self.lose_bus(now);
            return;
        }
        self.request.request_refresh();
        if self.flush_refresh().is_err() {
            self.lose_bus(now);
            return;
        }
        // Only a connection that took the rules and the read resets the backoff; a bus that
        // accepts and then refuses would otherwise re-arm at the floor on every attempt.
        self.failures = 0;
        // Seed the lid state: `emits-change` only reports later transitions, so a session that
        // starts with the lid already shut would otherwise never learn it.
        if lid_subscribed {
            self.request_lid();
        }
    }

    /// Stops publication: the battery reading is withdrawn (the snapshot reads `Unavailable`) and
    /// the lid state and CPU sample are dropped. The bus connection is kept for a later `start`.
    pub fn stop(&mut self) {
        self.started = false;
        self.request = RequestState::Idle;
        self.lid_closed = None;
        self.lid_request = None;
        self.retry_at = None;
        self.failures = 0;
        self.clear_cpu();
        self.mark_unavailable();
    }

    /// Drops a dead connection: the watch falls back to the silent dormant fd, the battery reading
    /// is withdrawn (the last lid reading is kept), and a reconnect is armed while started.
    fn lose_bus(&mut self, now: Instant) {
        self.pump = None;
        self.request = RequestState::Idle;
        self.lid_request = None;
        self.mark_unavailable();
        self.schedule_retry(now);
    }

    /// Called when the session watcher sees the bus hang up. Same degrade and backoff as a failed
    /// read, so the hung-up fd is never polled again.
    pub fn drop_bus(&mut self) {
        if self.pump.is_some() {
            self.lose_bus(Instant::now());
        }
    }

    /// Arms the next reconnect after a failed connect or a failed attach. Only while started.
    fn schedule_retry(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        self.retry_at = self.started.then(|| now + retry_delay(self.failures));
    }

    /// One reconnect attempt. A connection that cannot attach is dropped and retried later.
    fn try_connect(&mut self, now: Instant) {
        self.retry_at = None;
        let Ok(pump) = BusPump::connect(BusKind::System) else {
            self.schedule_retry(now);
            return;
        };
        self.pump = Some(pump);
        self.attach(now);
    }

    /// Reconnects when the armed retry is due and the bus is still absent. Returns `true` only when
    /// this call established a connection, so the caller re-registers the reactor watch on the new fd.
    pub fn retry_if_due(&mut self, now: Instant) -> bool {
        let due = self.pump.is_none() && self.retry_at.is_some_and(|at| now >= at);
        if !due {
            return false;
        }
        self.try_connect(now);
        self.pump.is_some()
    }

    /// Time-driven work, run on every reactor turn and on every deadline wake: abandons a lost
    /// reply, reconnects when the backoff is due, and sends any read that became due. Returns
    /// `true` when a new connection was established, so the caller re-registers its watch.
    pub fn tick(&mut self, now: Instant) -> bool {
        self.expire_stale(now);
        let connected = self.retry_if_due(now);
        if self.flush_refresh().is_err() {
            self.lose_bus(now);
        }
        connected
    }

    /// Abandons a request whose reply never came within `REPLY_TIMEOUT`. A battery read is queued
    /// again; a lid read is dropped, so the lid state then changes only by a signal.
    fn expire_stale(&mut self, now: Instant) {
        if let RequestState::Pending { since, .. } = self.request
            && now.saturating_duration_since(since) >= REPLY_TIMEOUT
        {
            self.request = RequestState::Ready;
        }
        if let Some((_, since)) = self.lid_request
            && now.saturating_duration_since(since) >= REPLY_TIMEOUT
        {
            self.lid_request = None;
        }
    }

    /// The instant the next reconnect or reply timeout is due; `None` when nothing is armed.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let read = match self.request {
            RequestState::Pending { since, .. } => Some(since + REPLY_TIMEOUT),
            RequestState::Idle | RequestState::Ready => None,
        };
        let lid = self.lid_request.map(|(_, since)| since + REPLY_TIMEOUT);
        let reconnect = self.retry_at.filter(|_| self.pump.is_none());
        [read, lid, reconnect].into_iter().flatten().min()
    }

    /// Time until [`Self::next_deadline`]. The session wait sleeps exactly this long, so nothing
    /// wakes on a fixed tick.
    #[must_use]
    pub fn next_deadline_in(&self, now: Instant) -> Option<Duration> {
        self.next_deadline()
            .map(|at| at.saturating_duration_since(now))
    }

    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.dormant.watch(self.pump.as_ref())
    }

    #[must_use]
    pub fn snapshot(&self) -> PowerSnapshot {
        self.snapshot
    }

    /// Last observed lid state: `Some(true)` while the lid is shut, `None` when no read or signal
    /// has arrived (no `UPower`, unreachable bus). Callers must treat `None` as "not known to be
    /// closed", never as a shutdown hint.
    #[must_use]
    pub const fn lid_closed(&self) -> Option<bool> {
        self.lid_closed
    }

    /// Asks the daemon object for `LidIsClosed`; used at start and after a `UPower` restart. A
    /// failed send leaves the state unknown instead of guessing.
    fn request_lid(&mut self) {
        let Some(pump) = self.pump.as_ref() else {
            return;
        };
        let Ok(message) =
            Message::new_method_call(UPOWER_SERVICE, UPOWER_ROOT, PROPERTIES_INTERFACE, GET)
        else {
            return;
        };
        let message = message
            .append1(UPOWER_INTERFACE.to_owned())
            .append1(LID_IS_CLOSED.to_owned());
        if let Ok(serial) = pump.send(message) {
            self.lid_request = Some((serial, Instant::now()));
        }
    }

    /// Applies the `Get` reply. Any other shape leaves the state unknown.
    fn apply_lid(&mut self, item: Option<&MessageItem>) {
        if let Some(closed) = lid_from_reply(item) {
            self.lid_closed = Some(closed);
        }
    }

    /// Applies `PropertiesChanged` on the daemon object. An invalidated (rather than carried)
    /// property is re-read, so a daemon that omits the value still converges.
    fn apply_lid_change(&mut self, items: &[MessageItem]) {
        if let Some(MessageItem::Dict(dict)) = items.get(1) {
            for (key, value) in dict.iter() {
                let (MessageItem::Str(key), MessageItem::Bool(closed)) =
                    (key, unwrap_variant(value))
                else {
                    continue;
                };
                if key.as_str() == LID_IS_CLOSED {
                    self.lid_closed = Some(*closed);
                }
            }
        }
        if let Some(MessageItem::Array(names)) = items.get(2)
            && names.iter().any(
                |name| matches!(name, MessageItem::Str(name) if name.as_str() == LID_IS_CLOSED),
            )
        {
            self.request_lid();
        }
    }

    /// Drains one bounded reactor turn and applies `UPower` replies and property changes.
    pub fn on_ready(&mut self) -> FlameResult<usize> {
        if self.pump.is_none() {
            return Ok(0);
        }
        // Lost replies are also expired by `tick` on their deadline; this covers a turn that
        // arrives first. The flush at the end of the turn re-reads.
        self.expire_stale(Instant::now());
        let Some(pump) = self.pump.as_ref() else {
            return Ok(0);
        };
        let mut events = Vec::new();
        let count = match pump.on_ready(|message| {
            if let Some(event) = parse_message(message) {
                events.push(event);
                return MessageDisposition::Handled;
            }
            MessageDisposition::Unhandled
        }) {
            Ok(count) => count,
            Err(error) => {
                // A dead bus (restart, EOF) stays readable forever: drop the pump so the watch
                // swaps to the silent dormant fd, and stop reporting the last battery reading.
                self.lose_bus(Instant::now());
                eprintln!("flamewm: UPower bus read failed, retrying later: {error}");
                return Ok(0);
            }
        };
        for event in events {
            match event {
                Event::Reply {
                    serial,
                    is_error,
                    items,
                } => {
                    // The lid read shares the connection but not the battery lifecycle.
                    if self
                        .lid_request
                        .is_some_and(|(pending, _)| pending == serial)
                    {
                        self.lid_request = None;
                        if !is_error {
                            self.apply_lid(items.first());
                        }
                        continue;
                    }
                    let RequestState::Pending {
                        serial: pending_serial,
                        generation: pending_generation,
                        ..
                    } = self.request
                    else {
                        continue;
                    };
                    if pending_serial != serial {
                        continue;
                    }
                    // Only an owner change or failure since the read was sent makes it stale. The
                    // snapshot is still `Unavailable` while the recovery read after a restart is
                    // in flight, so that state must not discard its reply.
                    let stale = pending_generation != self.generation;
                    self.request.settle();
                    if stale {
                        continue;
                    }
                    if is_error {
                        self.mark_unavailable();
                    } else {
                        self.apply_properties(items.first());
                    }
                }
                Event::Changed { items } if self.started => self.apply_change(&items),
                Event::LidChanged { items } if self.started => self.apply_lid_change(&items),
                Event::Changed { .. } | Event::LidChanged { .. } => {}
                Event::OwnerChanged { name, new_owner } if self.started => {
                    if name == UPOWER_SERVICE {
                        if new_owner.is_empty() {
                            self.request = RequestState::Idle;
                            self.lid_request = None;
                            self.mark_unavailable();
                        } else {
                            self.generation = self.generation.wrapping_add(1);
                            // A reply addressed to the previous owner cannot
                            // satisfy this refresh; release its single-flight slot.
                            self.request = RequestState::Ready;
                            // The new daemon starts from its own lid state.
                            self.request_lid();
                        }
                    }
                }
                Event::OwnerChanged { .. } => {}
            }
        }
        // A failed send means the connection is gone: take the same drop-and-degrade path as a
        // failed read instead of returning `Err`, which would end the WM turn.
        if let Err(error) = self.flush_refresh() {
            self.lose_bus(Instant::now());
            eprintln!("flamewm: UPower refresh send failed, retrying later: {error}");
        }
        Ok(count)
    }

    fn apply_change(&mut self, items: &[MessageItem]) {
        // A partial signal cannot rebuild an unavailable snapshot, but its arrival proves the
        // daemon is back: request a full re-read instead of staying dark until an owner change.
        if self.snapshot.available == ServiceAvailability::Unavailable {
            self.request.request_refresh();
            return;
        }
        self.apply_properties(items.get(1));
        if let Some(MessageItem::Array(names)) = items.get(2)
            && names.iter().any(|name| {
                matches!(name, MessageItem::Str(name)
                if matches!(
                    name.as_str(),
                    "Percentage"
                        | "State"
                        | "IsPresent"
                        | "EnergyRate"
                        | "TimeToEmpty"
                        | "TimeToFull"
                ))
            })
        {
            self.request.request_refresh();
        }
    }

    /// One read per drained burst, with at most one read in flight.
    fn flush_refresh(&mut self) -> FlameResult<()> {
        if !matches!(self.request, RequestState::Ready) {
            return Ok(());
        }
        let Some(pump) = self.pump.as_ref() else {
            return Ok(());
        };
        let message = Message::new_method_call(
            UPOWER_SERVICE,
            UPOWER_DISPLAY_DEVICE,
            PROPERTIES_INTERFACE,
            GET_ALL,
        )
        .map_err(|_| FlameError::invalid("UPower message construction failed"))?
        .append1(UPOWER_DEVICE_INTERFACE.to_owned());
        let serial = pump.send(message)?;
        self.request = RequestState::Pending {
            serial,
            generation: self.generation,
            since: std::time::Instant::now(),
            refresh_after: false,
        };
        // Only a successfully sent read consumes the intent; construction/send
        // failures above retain `Ready` so the next turn retries.
        Ok(())
    }

    /// Enables or disables the 1s CPU sampling lifecycle. Closing clears the published sample.
    pub fn set_battery_menu_open(&mut self, open: bool) {
        self.menu_open = open;
        if !open {
            self.clear_cpu();
        }
    }

    /// Whether this provider is sampling CPU for the battery menu. The reactor deadline is armed
    /// only while this holds, so the shell's own menu flag cannot arm a sampler that never runs.
    #[must_use]
    pub fn battery_menu_open(&self) -> bool {
        self.menu_open
    }

    fn clear_cpu(&mut self) {
        self.cpu.reset();
        let next = PowerSnapshot {
            cpu_percent: None,
            ..self.snapshot
        };
        self.publish(next);
    }

    /// One CPU sample tick, called only by the reactor-owned timer while the menu is open.
    /// Returns whether the published snapshot changed.
    pub fn sample_cpu(&mut self) -> bool {
        if !self.menu_open {
            return false;
        }
        let percent = read_cpu_ticks().and_then(|ticks| self.cpu.sample(ticks));
        let next = PowerSnapshot {
            cpu_percent: percent,
            ..self.snapshot
        };
        self.publish(next)
    }

    fn mark_unavailable(&mut self) {
        if self.snapshot.available != ServiceAvailability::Unavailable {
            self.generation = self.generation.wrapping_add(1);
        }
        let next = PowerSnapshot {
            available: ServiceAvailability::Unavailable,
            cpu_percent: self.snapshot.cpu_percent,
            ..PowerSnapshot::default()
        };
        self.publish(next);
    }

    fn apply_properties(&mut self, item: Option<&MessageItem>) {
        let Some(MessageItem::Dict(dict)) = item else {
            return;
        };
        let mut snapshot = self.snapshot;
        let previous_state = snapshot.state;
        let mut energy_rate = None;
        let mut state_changed = false;
        let mut fresh_empty = false;
        let mut fresh_full = false;
        for (key, value) in dict.iter() {
            let (MessageItem::Str(key), value) = (key, unwrap_variant(value)) else {
                continue;
            };
            match (key.as_str(), value) {
                ("Percentage", MessageItem::Double(value)) => {
                    snapshot.percent = clamp_percent(*value);
                }
                ("State", MessageItem::UInt32(value)) => {
                    snapshot.state = power_state_from_upower(*value);
                    state_changed = true;
                }
                ("IsPresent", MessageItem::Bool(value)) => snapshot.present = *value,
                ("EnergyRate", MessageItem::Double(value)) => energy_rate = Some(*value),
                ("TimeToEmpty", MessageItem::Int64(value)) => {
                    snapshot.time_to_empty_secs = positive_seconds(*value);
                    fresh_empty = true;
                }
                ("TimeToFull", MessageItem::Int64(value)) => {
                    snapshot.time_to_full_secs = positive_seconds(*value);
                    fresh_full = true;
                }
                _ => {}
            }
        }
        if !snapshot.present {
            snapshot.percent = 0;
            snapshot.state = PowerState::Unknown;
            snapshot.time_to_empty_secs = None;
            snapshot.time_to_full_secs = None;
            snapshot.power_rate_mw = None;
        }
        // Estimates from an earlier state (or a non-flow state) are stale; an
        // estimate carried by this same dictionary is fresh and survives.
        let transitioned = snapshot.state != previous_state;
        if is_flow_state(snapshot.state) {
            if (transitioned && !fresh_empty) || snapshot.state == PowerState::Charging {
                snapshot.time_to_empty_secs = None;
            }
            if (transitioned && !fresh_full) || snapshot.state == PowerState::Discharging {
                snapshot.time_to_full_secs = None;
            }
        } else {
            snapshot.time_to_empty_secs = None;
            snapshot.time_to_full_secs = None;
        }
        if let Some(rate) = energy_rate {
            snapshot.power_rate_mw = power_rate_mw(snapshot.state, rate);
        } else if state_changed || !is_flow_state(snapshot.state) {
            snapshot.power_rate_mw = None;
        }
        snapshot.available = ServiceAvailability::Available;
        self.publish(snapshot);
    }
}

fn positive_seconds(value: i64) -> Option<u32> {
    (value > 0).then(|| value.min(i64::from(u32::MAX)) as u32)
}

fn parse_message(message: &dbus::Message) -> Option<Event> {
    if message.msg_type() == MessageType::MethodReturn || message.msg_type() == MessageType::Error {
        return message.get_reply_serial().map(|serial| Event::Reply {
            serial,
            is_error: message.msg_type() == MessageType::Error,
            items: message.get_items(),
        });
    }
    // Only the bus daemon may report the service leaving; a peer can unicast the same header.
    if message.msg_type() == MessageType::Signal
        && flamewm_dbus_reactor::sent_by_bus_daemon(message)
        && message.interface().as_deref() == Some("org.freedesktop.DBus")
        && message.member().as_deref() == Some("NameOwnerChanged")
    {
        let items = message.get_items();
        let name = match items.first() {
            Some(MessageItem::Str(name)) => name.clone(),
            _ => return None,
        };
        let new_owner = match items.get(2) {
            Some(MessageItem::Str(owner)) => owner.clone(),
            _ => return None,
        };
        return Some(Event::OwnerChanged { name, new_owner });
    }
    if message.msg_type() != MessageType::Signal
        || message.interface().as_deref() != Some(PROPERTIES_INTERFACE)
        || message.member().as_deref() != Some(PROPERTIES_CHANGED)
    {
        return None;
    }
    let path = message.path();
    let path = path.as_deref().unwrap_or_default();
    let items = message.get_items();
    // The lid switch is a property of the daemon object, not of the display device.
    if path == UPOWER_ROOT {
        return matches!(items.first(), Some(MessageItem::Str(name)) if name == UPOWER_INTERFACE)
            .then_some(Event::LidChanged { items });
    }
    if !is_system_power_source(path) {
        return None;
    }
    let is_device =
        matches!(items.first(), Some(MessageItem::Str(name)) if name == UPOWER_DEVICE_INTERFACE);
    is_device.then_some(Event::Changed { items })
}

/// The bool inside a `Get("LidIsClosed")` reply, which arrives wrapped in a `Variant`. Any other
/// shape, or no item, is `None`: the lid is not known to be shut.
fn lid_from_reply(item: Option<&MessageItem>) -> Option<bool> {
    match unwrap_variant(item?) {
        MessageItem::Bool(closed) => Some(*closed),
        _ => None,
    }
}

/// One synchronous `LidIsClosed` read for the login path, which restores monitors before the
/// window manager and its reactor exist. Same reader and decoding as [`PowerProvider`]. `None` when
/// the system bus or `UPower` does not answer within `timeout`.
#[must_use]
pub fn read_lid_closed_once(timeout: std::time::Duration) -> Option<bool> {
    let pump = BusPump::connect(BusKind::System).ok()?;
    let message = Message::new_method_call(UPOWER_SERVICE, UPOWER_ROOT, PROPERTIES_INTERFACE, GET)
        .ok()?
        .append1(UPOWER_INTERFACE.to_owned())
        .append1(LID_IS_CLOSED.to_owned());
    let reply = pump.send_with_reply(message, timeout).ok()?;
    lid_from_reply(reply.get_items().first())
}

fn unwrap_variant(item: &MessageItem) -> &MessageItem {
    match item {
        MessageItem::Variant(value) => unwrap_variant(value),
        item => item,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upower_state_maps_known_values_and_marks_pending_unknown() {
        assert_eq!(power_state_from_upower(1), PowerState::Charging);
        assert_eq!(power_state_from_upower(2), PowerState::Discharging);
        assert_eq!(power_state_from_upower(3), PowerState::Empty);
        assert_eq!(power_state_from_upower(4), PowerState::Full);
        // Pending charge/discharge (5/6) keep their expected energy-flow direction.
        assert_eq!(power_state_from_upower(5), PowerState::Charging);
        assert_eq!(power_state_from_upower(6), PowerState::Discharging);
        assert_eq!(power_state_from_upower(99), PowerState::Unknown);
    }

    #[test]
    fn percent_is_clamped_and_rounded() {
        assert_eq!(clamp_percent(-3.0), 0);
        assert_eq!(clamp_percent(f64::NAN), 0);
        assert_eq!(clamp_percent(86.6), 87);
        assert_eq!(clamp_percent(100.4), 100);
        assert_eq!(clamp_percent(250.0), 100);
    }

    #[test]
    fn only_display_device_is_the_system_power_source() {
        assert!(is_system_power_source(UPOWER_DISPLAY_DEVICE));
        assert!(!is_system_power_source(
            "/org/freedesktop/UPower/devices/mouse_hidpp_battery_1"
        ));
        assert!(!is_system_power_source(
            "/org/freedesktop/UPower/devices/battery_BAT0"
        ));
        assert!(!is_system_power_source(""));
    }

    #[test]
    fn cpu_line_excludes_idle_and_iowait_from_busy() {
        let ticks = parse_cpu_ticks("cpu  100 0 50 800 20 5 5 0 0 0").expect("cpu line");
        assert_eq!(
            ticks,
            CpuTicks {
                busy: 160,
                total: 980
            }
        );
        assert_eq!(parse_cpu_ticks("cpu0 1 2 3 4"), None);
        assert_eq!(parse_cpu_ticks("cpu 1 2 3"), None);
        assert_eq!(parse_cpu_ticks("cpu 1 x 3 4"), None);
    }

    #[test]
    fn first_sample_is_none_and_delta_is_busy_share() {
        let first = CpuTicks {
            busy: 100,
            total: 1000,
        };
        let second = CpuTicks {
            busy: 150,
            total: 1200,
        };
        assert_eq!(cpu_percent(None, first), None);
        assert_eq!(cpu_percent(Some(first), second), Some(25));
        let mut sampler = CpuSampler::default();
        assert_eq!(sampler.sample(first), None);
        assert_eq!(sampler.sample(second), Some(25));
    }

    #[test]
    fn counter_wrap_or_empty_interval_yields_no_sample() {
        let high = CpuTicks {
            busy: 500,
            total: 2000,
        };
        let wrapped = CpuTicks {
            busy: 10,
            total: 100,
        };
        assert_eq!(cpu_percent(Some(high), wrapped), None);
        assert_eq!(cpu_percent(Some(high), high), None);
        let mut sampler = CpuSampler::default();
        let _ = sampler.sample(high);
        assert_eq!(sampler.sample(wrapped), None);
        assert_eq!(
            sampler.sample(CpuTicks {
                busy: 20,
                total: 300
            }),
            Some(5)
        );
    }

    #[test]
    fn cpu_percent_is_bounded_to_100() {
        let previous = CpuTicks { busy: 0, total: 0 };
        let next = CpuTicks {
            busy: 10,
            total: 10,
        };
        assert_eq!(cpu_percent(Some(previous), next), Some(100));
    }

    #[test]
    fn property_map_keys_are_unwrapped_from_variants() {
        let mut provider = test_provider();
        let dict = props(vec![
            ("Percentage", MessageItem::Double(86.7)),
            ("State", MessageItem::UInt32(4)),
            ("IsPresent", MessageItem::Bool(true)),
        ]);
        provider.apply_properties(Some(&dict));
        let snapshot = provider.snapshot();
        assert_eq!(snapshot.available, ServiceAvailability::Available);
        assert_eq!(snapshot.percent, 87);
        assert_eq!(snapshot.state, PowerState::Full);
        assert!(snapshot.present);
    }

    #[test]
    fn lid_reply_decodes_only_a_bool_inside_the_variant() {
        let closed = MessageItem::Variant(Box::new(MessageItem::Bool(true)));
        assert_eq!(lid_from_reply(Some(&closed)), Some(true));
        let open = MessageItem::Variant(Box::new(MessageItem::Bool(false)));
        assert_eq!(lid_from_reply(Some(&open)), Some(false));
        assert_eq!(lid_from_reply(Some(&MessageItem::UInt32(1))), None);
        assert_eq!(lid_from_reply(None), None);
    }

    #[test]
    fn lid_get_reply_sets_the_closed_state() {
        let mut provider = test_provider();
        let reply = MessageItem::Variant(Box::new(MessageItem::Bool(true)));
        provider.apply_lid(Some(&reply));
        assert_eq!(provider.lid_closed(), Some(true));
        // A reply of any other shape leaves the state unknown instead of assuming "open".
        let mut provider = test_provider();
        provider.apply_lid(Some(&MessageItem::UInt32(1)));
        assert_eq!(provider.lid_closed(), None);
        provider.apply_lid(None);
        assert_eq!(provider.lid_closed(), None);
    }

    #[test]
    fn lid_property_change_on_the_daemon_object_updates_the_state() {
        let mut provider = test_provider();
        provider.apply_lid_change(&[
            MessageItem::Str(UPOWER_INTERFACE.to_owned()),
            props(vec![(LID_IS_CLOSED, MessageItem::Bool(true))]),
        ]);
        assert_eq!(provider.lid_closed(), Some(true));
        provider.apply_lid_change(&[
            MessageItem::Str(UPOWER_INTERFACE.to_owned()),
            props(vec![(LID_IS_CLOSED, MessageItem::Bool(false))]),
        ]);
        assert_eq!(provider.lid_closed(), Some(false));
    }

    #[test]
    fn invalidated_lid_property_requests_a_reread() {
        let mut provider = test_provider();
        provider.apply_lid_change(&[
            MessageItem::Str(UPOWER_INTERFACE.to_owned()),
            props(vec![("OnBattery", MessageItem::Bool(true))]),
            MessageItem::new_array(vec![MessageItem::Str(LID_IS_CLOSED.to_owned())])
                .expect("invalidations"),
        ]);
        // The fixture has no bus pump, so the re-read leaves both the request and the state unset.
        assert_eq!(provider.lid_request, None);
        assert_eq!(provider.lid_closed(), None);
    }

    #[test]
    fn sampling_is_noop_while_battery_menu_is_closed() {
        let mut provider = PowerProvider::connect().expect("provider");
        assert_eq!(provider.snapshot().cpu_percent, None);
        assert!(!provider.sample_cpu());
        assert!(!provider.sample_cpu());
        assert_eq!(provider.snapshot().cpu_percent, None);
    }

    #[test]
    fn menu_close_clears_cpu_and_closed_menu_never_samples() {
        let mut provider = PowerProvider::connect().expect("provider");
        provider.snapshot.cpu_percent = Some(42);
        assert!(!provider.sample_cpu());
        provider.set_battery_menu_open(false);
        assert_eq!(provider.snapshot().cpu_percent, None);
    }

    fn test_provider() -> PowerProvider {
        PowerProvider {
            pump: None,
            dormant: DormantWatch::new().expect("pair"),
            request: RequestState::Idle,
            // Partial property dicts omit IsPresent; the fixture describes a present battery.
            snapshot: PowerSnapshot {
                present: true,
                ..PowerSnapshot::default()
            },
            cpu: CpuSampler::default(),
            menu_open: false,
            started: false,
            revision: 0,
            generation: 0,
            lid_closed: None,
            lid_request: None,
            failures: 0,
            retry_at: None,
        }
    }

    fn props(entries: Vec<(&str, MessageItem)>) -> MessageItem {
        MessageItem::new_dict(
            entries
                .into_iter()
                .map(|(key, value)| {
                    (
                        MessageItem::Str(key.to_owned()),
                        MessageItem::Variant(Box::new(value)),
                    )
                })
                .collect(),
        )
        .expect("dict")
    }

    #[test]
    fn invalidations_coalesce_without_delaying_changed_values() {
        let mut provider = test_provider();
        let change = |invalidated: &str| {
            [
                MessageItem::Str(UPOWER_DEVICE_INTERFACE.to_owned()),
                props(vec![("Percentage", MessageItem::Double(70.0))]),
                MessageItem::new_array(vec![MessageItem::Str(invalidated.to_owned())])
                    .expect("invalidations"),
            ]
        };
        provider.apply_change(&change("IconName"));
        assert_eq!(provider.snapshot().percent, 70);
        assert_eq!(provider.request, RequestState::Idle);

        provider.request = RequestState::Pending {
            serial: 1,
            generation: 0,
            since: std::time::Instant::now(),
            refresh_after: false,
        };
        provider.apply_change(&change("EnergyRate"));
        provider.apply_change(&change("State"));
        // Both invalidations coalesce into one queued refresh behind the in-flight read.
        assert!(matches!(
            provider.request,
            RequestState::Pending {
                serial: 1,
                refresh_after: true,
                ..
            }
        ));
        provider.request.settle();
        assert_eq!(provider.request, RequestState::Ready);
        provider
            .flush_refresh()
            .expect("retain the refresh intent without a bus pump");
        assert_eq!(provider.request, RequestState::Ready);
    }

    #[test]
    fn signal_while_unavailable_requests_a_full_reread() {
        let mut provider = test_provider();
        provider.mark_unavailable();
        assert_eq!(provider.request, RequestState::Idle);
        provider.apply_change(&[
            MessageItem::Str(UPOWER_DEVICE_INTERFACE.to_owned()),
            props(vec![("Percentage", MessageItem::Double(70.0))]),
        ]);
        // The partial dictionary must not revive the snapshot; the read it asks for is queued.
        assert_eq!(
            provider.snapshot().available,
            ServiceAvailability::Unavailable
        );
        assert_eq!(provider.request, RequestState::Ready);
    }

    fn rate_after(state: u32, rate: Option<f64>) -> Option<u32> {
        let mut provider = test_provider();
        let mut entries = vec![("State", MessageItem::UInt32(state))];
        if let Some(rate) = rate {
            entries.push(("EnergyRate", MessageItem::Double(rate)));
        }
        provider.apply_properties(Some(&props(entries)));
        provider.snapshot().power_rate_mw
    }

    const DISCHARGING: u32 = 2;
    const CHARGING: u32 = 1;

    #[test]
    fn energy_rate_absent_is_none() {
        assert_eq!(rate_after(DISCHARGING, None), None);
    }

    #[test]
    fn energy_rate_zero_is_none_never_zero_watts() {
        assert_eq!(rate_after(DISCHARGING, Some(0.0)), None);
    }

    #[test]
    fn energy_rate_discharging_converts_watts_to_milliwatts() {
        assert_eq!(rate_after(DISCHARGING, Some(12.34)), Some(12340));
    }

    #[test]
    fn energy_rate_charging_is_reported() {
        assert_eq!(rate_after(CHARGING, Some(5.5)), Some(5500));
    }

    #[test]
    fn energy_rate_non_finite_is_none() {
        assert_eq!(rate_after(DISCHARGING, Some(f64::NAN)), None);
        assert_eq!(rate_after(DISCHARGING, Some(f64::INFINITY)), None);
        assert_eq!(rate_after(DISCHARGING, Some(f64::NEG_INFINITY)), None);
    }

    #[test]
    fn energy_rate_negative_is_none() {
        assert_eq!(rate_after(DISCHARGING, Some(-3.0)), None);
    }

    #[test]
    fn energy_rate_ignored_when_full() {
        assert_eq!(rate_after(4, Some(12.0)), None);
    }

    #[test]
    fn energy_rate_ignored_when_state_unknown() {
        assert_eq!(rate_after(0, Some(12.0)), None);
    }

    #[test]
    fn energy_rate_ignored_without_battery() {
        let mut provider = test_provider();
        provider.apply_properties(Some(&props(vec![
            ("IsPresent", MessageItem::Bool(false)),
            ("State", MessageItem::UInt32(0)),
            ("EnergyRate", MessageItem::Double(0.0)),
        ])));
        assert_eq!(provider.snapshot().power_rate_mw, None);
    }

    #[test]
    fn energy_rate_follows_properties_changed_updates() {
        let mut provider = test_provider();
        provider.apply_properties(Some(&props(vec![
            ("State", MessageItem::UInt32(DISCHARGING)),
            ("EnergyRate", MessageItem::Double(12.34)),
        ])));
        assert_eq!(provider.snapshot().power_rate_mw, Some(12340));

        provider.apply_properties(Some(&props(vec![(
            "EnergyRate",
            MessageItem::Double(15.0),
        )])));
        assert_eq!(provider.snapshot().power_rate_mw, Some(15000));

        provider.apply_properties(Some(&props(vec![("State", MessageItem::UInt32(4))])));
        assert_eq!(provider.snapshot().power_rate_mw, None);
    }

    #[test]
    fn stop_withdraws_the_battery_reading() {
        let mut provider = test_provider();
        provider.snapshot.available = ServiceAvailability::Available;
        provider.stop();
        assert_eq!(
            provider.snapshot().available,
            ServiceAvailability::Unavailable
        );
        assert!(!provider.snapshot().present);
    }

    #[test]
    fn lost_bus_withdraws_the_battery_and_arms_the_first_reconnect() {
        let mut provider = test_provider();
        provider.started = true;
        provider.apply_properties(Some(&props(vec![(
            "State",
            MessageItem::UInt32(DISCHARGING),
        )])));
        assert_eq!(
            provider.snapshot().available,
            ServiceAvailability::Available
        );
        let now = Instant::now();
        provider.lose_bus(now);
        assert_eq!(
            provider.snapshot().available,
            ServiceAvailability::Unavailable
        );
        assert_eq!(provider.request, RequestState::Idle);
        assert_eq!(provider.next_deadline_in(now), Some(retry_delay(1)));
    }

    #[test]
    fn failed_reconnects_back_off_up_to_the_cap() {
        let mut provider = test_provider();
        provider.started = true;
        // One fixed instant for arming and measuring: the wait is exactly the schedule.
        let now = Instant::now();
        for failures in 1..=12_u32 {
            provider.schedule_retry(now);
            assert_eq!(
                provider.next_deadline_in(now),
                Some(retry_delay(failures)),
                "failure {failures}"
            );
        }
        assert_eq!(provider.next_deadline_in(now), Some(retry_delay(u32::MAX)));
    }

    #[test]
    fn start_without_a_bus_arms_the_first_retry_and_stop_clears_it() {
        let mut provider = test_provider();
        assert_eq!(provider.next_deadline(), None, "not started");
        provider.start();
        let wait = provider
            .next_deadline_in(Instant::now())
            .expect("armed while the bus is absent");
        assert!(
            wait <= retry_delay(1),
            "first retry within one floor: {wait:?}"
        );
        assert!(wait > Duration::ZERO);
        provider.stop();
        assert_eq!(provider.next_deadline(), None);
        assert_eq!(provider.failures, 0);
    }

    #[test]
    fn dropping_an_already_absent_bus_does_not_count_a_failure() {
        let mut provider = test_provider();
        provider.started = true;
        provider.drop_bus();
        assert_eq!(provider.failures, 0);
        assert_eq!(provider.next_deadline(), None);
    }

    #[test]
    fn lost_get_all_reply_expires_at_its_deadline_without_a_reactor_turn() {
        let mut provider = test_provider();
        let sent = Instant::now();
        provider.request = RequestState::Pending {
            serial: 1,
            generation: 0,
            since: sent,
            refresh_after: false,
        };
        assert_eq!(provider.next_deadline(), Some(sent + REPLY_TIMEOUT));
        // Not yet due: the pending read stays in flight.
        provider.tick(
            (sent + REPLY_TIMEOUT)
                .checked_sub(Duration::from_millis(1))
                .unwrap(),
        );
        assert!(matches!(provider.request, RequestState::Pending { .. }));
        // The deadline wake alone abandons it, so the next read is no longer wedged.
        provider.tick(sent + REPLY_TIMEOUT);
        assert_eq!(provider.request, RequestState::Ready);
        assert_eq!(provider.next_deadline(), None);
    }

    #[test]
    fn lost_lid_reply_is_released_at_its_deadline() {
        let mut provider = test_provider();
        let sent = Instant::now();
        provider.lid_request = Some((7, sent));
        assert_eq!(provider.next_deadline(), Some(sent + REPLY_TIMEOUT));
        provider.tick(
            (sent + REPLY_TIMEOUT)
                .checked_sub(Duration::from_millis(1))
                .unwrap(),
        );
        assert_eq!(provider.lid_request, Some((7, sent)), "not yet due");
        provider.tick(sent + REPLY_TIMEOUT);
        assert_eq!(provider.lid_request, None);
    }
}
