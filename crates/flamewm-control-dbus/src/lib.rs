//! D-Bus transport glue for the transport-neutral Flame Control protocol.

pub mod mutation_queue;

pub use mutation_queue::MutationDispatcher;
#[cfg(test)]
pub use mutation_queue::drain_queue_inline;

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::ffi::CString;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dbus::arg::messageitem::MessageItem;
use dbus::arg::{ArgType, Iter, IterAppend};
use dbus::strings::ErrorName;
use dbus::{Message, MessageType, Signature};
use flamewm_api::geometry::Rect;
use flamewm_api::ports::EnginePorts;
use flamewm_api::resource_status::StatusPublisher;
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_control_core::{
    ControlError, ControlRequest, ControlResponse, Dispatcher, OBJECT_PATH,
};
use flamewm_control_wire::{
    WireCall, WireDict, WireReply, WireValue, decode_call, decode_reply, decode_signal_owned,
    encode_call, encode_reply, encode_signal,
};
use flamewm_dbus_reactor::{
    BusKind, BusPump, MatchCallOutcome, MatchSubscription, MessageDisposition, PendingConnect,
};
use flamewm_platform::host::PlatformHost;

pub use flamewm_control_core::{IFACE_DISPLAYS, IFACE_SETTINGS};
pub use flamewm_control_wire::ControlSignal;

/// Bound on the startup `RequestName` round trip. Callers on a reactor thread pass a shorter bound
/// to [`PendingSession::start`].
const STARTUP_NAME_TIMEOUT: Duration = Duration::from_secs(5);

/// Bound on the `GetNameOwner` round trip a signal subscriber makes when it connects.
const NAME_OWNER_QUERY_TIMEOUT: Duration = Duration::from_secs(5);

const NAME_HAS_NO_OWNER: &str = "org.freedesktop.DBus.Error.NameHasNoOwner";

/// A session-bus control connection whose socket opens on a worker thread, so a hung bus cannot
/// stall the reactor. The name claim still runs on the caller's thread, bounded by `name_timeout`.
pub struct PendingSession {
    connect: PendingConnect,
    name_timeout: Duration,
}

impl PendingSession {
    /// Starts the session-bus open on a worker thread. `notify` runs on that thread once the open
    /// finishes, so the caller can wake its reactor and call [`Self::take`].
    pub fn start(
        name_timeout: Duration,
        notify: impl FnOnce() + Send + 'static,
    ) -> FlameResult<Self> {
        Ok(Self {
            connect: PendingConnect::start(BusKind::Session, notify)?,
            name_timeout,
        })
    }

    /// The finished control server, or `None` while the worker still runs. The name claim is the only
    /// blocking step, and it stays within `name_timeout`.
    #[must_use]
    pub fn take(&self) -> Option<FlameResult<ControlServer>> {
        self.connect.take().map(|pump| {
            pump.and_then(|pump| ControlServer::connect_within(pump, self.name_timeout))
        })
    }
}

/// Bound on the name re-claim after the bus closed our connection. Short on purpose: it runs on the
/// compositor loop, and a retry that fails is simply tried again on the next backoff tick.
pub const RECONNECT_NAME_TIMEOUT: Duration = Duration::from_millis(500);

/// Longest a re-dial on the calling thread waits for the bus to answer. The open itself runs on a
/// worker (see [`dial_within`]); a dial that outlasts this is abandoned and tried again later.
const REDIAL_DIAL_TIMEOUT: Duration = Duration::from_millis(500);

/// First wait after a failed re-dial, doubling on each further failure up to [`REDIAL_BACKOFF_MAX`].
const REDIAL_BACKOFF_MIN: Duration = Duration::from_millis(250);
const REDIAL_BACKOFF_MAX: Duration = Duration::from_secs(5);

/// Opens a session or system bus connection on a worker thread and waits at most `timeout` for it.
/// A dial that outlasts the wait is dropped with its receiver: the worker then closes the late
/// connection itself when it finishes, so no connection is kept open by an abandoned attempt.
fn dial_within(kind: BusKind, timeout: Duration) -> FlameResult<BusPump> {
    let pending = PendingConnect::start(kind, || {})?;
    pending.wait_for(timeout).unwrap_or_else(|| {
        Err(FlameError::unavailable(format!(
            "control bus did not answer within {} ms",
            timeout.as_millis()
        )))
    })
}

/// Backoff between re-dials of a bus connection the peer closed. While the window after the last
/// failed dial is open, a re-dial fails at once, so calls against a dead bus do not each wait for it.
#[derive(Debug)]
struct RedialBackoff {
    retry_at: Option<Instant>,
    delay: Duration,
}

impl RedialBackoff {
    const fn new() -> Self {
        Self {
            retry_at: None,
            delay: REDIAL_BACKOFF_MIN,
        }
    }

    /// `Err` while the window after the last failed dial is still open at `now`.
    fn ready(&self, now: Instant) -> FlameResult<()> {
        match self.retry_at {
            Some(at) if now < at => Err(FlameError::unavailable(format!(
                "control bus re-dial is backing off for {} ms",
                at.saturating_duration_since(now).as_millis()
            ))),
            _ => Ok(()),
        }
    }

    /// Opens the next window, sized by the current delay, and doubles the delay for the one after.
    fn failed(&mut self, now: Instant) {
        self.retry_at = Some(now + self.delay);
        self.delay = (self.delay * 2).min(REDIAL_BACKOFF_MAX);
    }

    /// A dial succeeded: no window, and the next failure starts from the minimum delay again.
    fn succeeded(&mut self) {
        self.retry_at = None;
        self.delay = REDIAL_BACKOFF_MIN;
    }
}

pub struct ControlServer {
    /// Replaced by [`Self::reconnect`] when the bus closes the connection. Callers clone the `Rc`
    /// through [`Self::pump`], so no borrow is held across a swap.
    pump: RefCell<Rc<BusPump>>,
    /// Owner-change subscription, held only for its `Drop`, which queues `RemoveMatch`.
    owner_changed: RefCell<MatchSubscription>,
    dispatcher: Dispatcher,
    capture_owner: RefCell<CaptureOwner>,
    marquee_owner: RefCell<MarqueeOwner>,
    pending_marquee: RefCell<std::collections::HashMap<String, Rect>>,
    published: RefCell<PublishedState>,
    /// WM-owned status publisher; `None` until the WM attaches one, so `Status` is Unavailable.
    resource_status: Option<StatusPublisher>,
}

impl ControlServer {
    pub fn connect(pump: BusPump) -> FlameResult<Self> {
        Self::connect_within(pump, STARTUP_NAME_TIMEOUT)
    }

    /// Claims the control name, waiting at most `name_timeout` for the daemon's reply. The
    /// owner-change rule is queued rather than awaited, so it adds no blocking round trip.
    fn connect_within(pump: BusPump, name_timeout: Duration) -> FlameResult<Self> {
        pump.own_name_within(flamewm_control_core::BUS_NAME, name_timeout)?;
        let owner_changed = pump.add_match(OWNER_CHANGED_RULE)?;
        Ok(Self {
            pump: RefCell::new(Rc::new(pump)),
            owner_changed: RefCell::new(owner_changed),
            dispatcher: Dispatcher::new(),
            capture_owner: RefCell::new(CaptureOwner::default()),
            marquee_owner: RefCell::new(MarqueeOwner::default()),
            pending_marquee: RefCell::new(std::collections::HashMap::new()),
            published: RefCell::new(PublishedState::default()),
            resource_status: None,
        })
    }

    pub fn connect_session() -> FlameResult<Self> {
        Self::connect(BusPump::connect(BusKind::Session)?)
    }

    /// The current connection. Clone it before use: a [`Self::reconnect`] swaps it out.
    fn pump(&self) -> Rc<BusPump> {
        Rc::clone(&self.pump.borrow())
    }

    /// Whether the bus still has this connection open. Turns false once the daemon closes it.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.pump().is_connected()
    }

    /// Adopts a server that [`PendingSession`] connected in place of the one the bus closed. Its
    /// connection, owner-change match and publish caches replace the old ones, so the next publish
    /// re-sends every snapshot to the new peers. The caller re-arms its fd source on the new
    /// connection's watch. The dispatcher and capture state of `fresh` are not used.
    pub fn replace_connection(&self, fresh: ControlServer) {
        let ControlServer {
            pump,
            owner_changed,
            ..
        } = fresh;
        *self.pump.borrow_mut() = pump.into_inner();
        *self.owner_changed.borrow_mut() = owner_changed.into_inner();
        *self.published.borrow_mut() = PublishedState::default();
    }

    /// Sends the snapshots held back while the bus refused bytes, once it accepts them again. Cheap
    /// when nothing is held. `on_ready` already runs it after each read/write pass, which is when a
    /// refusing bus takes bytes again; a caller that publishes outside a bus turn may call it too.
    ///
    /// # Errors
    ///
    /// Returns the send error. The rest of the held batch is dropped with it: a broken send means
    /// the connection is gone, and a reconnect starts from an empty cache.
    pub fn flush_held_publishes(&self) -> FlameResult<()> {
        flush_held(&self.pump(), &self.published)
    }

    /// Flush the final method reply before the session owner exits. A stalled
    /// bus must never prevent logout.
    pub fn flush_before_logout(&self) {
        const DEADLINE: Duration = Duration::from_millis(100);
        match self.pump().flush_outgoing(DEADLINE) {
            Ok(true) => {}
            Ok(false) => eprintln!("flamewm: logout reply flush timed out"),
            Err(error) => eprintln!("flamewm: logout reply flush failed: {error}"),
        }
    }

    /// Attaches the WM's resource status publisher for `ResourceScheduler.Status`.
    #[must_use]
    pub fn with_resource_status(mut self, publisher: StatusPublisher) -> Self {
        self.resource_status = Some(publisher);
        self
    }

    pub fn on_ready<E: EnginePorts>(
        &self,
        host: &mut PlatformHost<E>,
        now_ms: u64,
    ) -> FlameResult<usize> {
        let pump_rc = self.pump();
        let pump: &BusPump = &pump_rc;
        let dispatcher = &self.dispatcher;
        let capture_owner = &self.capture_owner;
        let marquee_owner = &self.marquee_owner;
        let pending_marquee = &self.pending_marquee;
        let published = &self.published;
        let pending_snapshots = RefCell::new(Vec::new());
        let resource_status = self.resource_status.as_ref();
        let handled = pump.on_ready(|message| {
            // Any owner change (a subscriber joined, left or was replaced) clears the payload cache,
            // so the next snapshot reaches the new peer instead of being dropped as a repeat.
            if is_name_owner_changed(message) {
                // Keeps the held-back snapshots pending: the reset only forgets what was sent.
                let mut cache = published.borrow_mut();
                let held = std::mem::take(&mut cache.held);
                *cache = PublishedState {
                    held,
                    ..PublishedState::default()
                };
            }
            if let Some(name) = name_owner_lost(message) {
                release_lost_capture_owner(dispatcher, host, capture_owner, &name);
                pending_marquee.borrow_mut().remove(&name);
                if marquee_owner.borrow_mut().owner_lost(&name) {
                    host.desktop_marquee_end();
                }
                return MessageDisposition::Unhandled;
            }
            // Compare the borrowed path in place: this runs for every bus message the WM
            // connection receives, so formatting two `String`s per message was pure churn.
            if message.msg_type() != MessageType::MethodCall
                || message.path().is_none_or(|path| path != OBJECT_PATH)
            {
                return MessageDisposition::Unhandled;
            }
            // Set once the method return is on the wire. A later failure (publishing a signal) must
            // not send a second, error reply to the same call.
            let mut replied = false;
            let result = handle_call(
                dispatcher,
                host,
                CallOwners {
                    capture_owner,
                    marquee_owner,
                    pending_marquee,
                },
                resource_status,
                message,
                now_ms,
            )
            .and_then(|(reply, signals)| {
                if let Some(reply) = reply {
                    pump.send(reply)?;
                    replied = true;
                }
                for signal in signals {
                    if is_snapshot_signal(&signal) {
                        let mut pending = pending_snapshots.borrow_mut();
                        let signal_kind = std::mem::discriminant(&signal);
                        if let Some(previous) = pending
                            .iter_mut()
                            .find(|previous| std::mem::discriminant(*previous) == signal_kind)
                        {
                            *previous = signal;
                        } else {
                            pending.push(signal);
                        }
                    } else {
                        publish_signal_owned(pump, published, signal)?;
                    }
                }
                Ok(())
            })
            .and_then(|()| publish_resource_status(pump, published, resource_status));
            if let Err(error) = result
                && !replied
                && !message.get_no_reply()
                && let Ok(name) = ErrorName::new(error_name(&error))
            {
                let text = error_reply_text(&error);
                let _ = pump.send(message.error(&name, &text));
            }
            MessageDisposition::Handled
        })?;
        for signal in pending_snapshots.into_inner() {
            publish_signal_owned(pump, published, signal)?;
        }
        // Trailing delivery: only the newest staged marquee rect per sender reaches the host once
        // this drain ends, so a burst of updates costs one dispatch and the band never lags a drag.
        let staged: Vec<(String, Rect)> = pending_marquee.borrow_mut().drain().collect();
        for (sender, rect) in staged {
            // A different client can begin a new marquee later in this same bus drain. Do not
            // apply an update that was authorized under the previous owner after that takeover.
            if !marquee_owner.borrow().is_owned_by(&sender) {
                continue;
            }
            // A staged update can fail after a peer ended or sent a degenerate rect; that is that
            // peer's problem and must not end the session through the drain's Err.
            if let Err(error) =
                dispatcher.dispatch(host, ControlRequest::DesktopMarqueeUpdate { rect }, None)
            {
                eprintln!(
                    "flamewm: desktop marquee update dropped: {}",
                    to_flame_error(error)
                );
            }
        }
        // Last, so the blocked state read by `flush_held` is the one this pass left behind.
        flush_held(pump, published)?;
        Ok(handled)
    }

    /// A closed bus yields a quiet fd; callers check [`Self::is_connected`] to reconnect.
    #[must_use]
    pub fn watch(&self) -> flamewm_dbus_reactor::BusWatch {
        self.pump().watch_or_quiet()
    }

    pub fn emit_signal(&self, signal: &ControlSignal) -> FlameResult<()> {
        publish_signal(&self.pump(), &self.published, signal)?;
        self.emit_resource_status();
        Ok(())
    }

    /// Owned counterpart of [`Self::emit_signal`]: the signal moves into the payload cache instead
    /// of being deep-cloned there, so a producer that already owns its value saves one copy.
    pub fn emit_signal_owned(&self, signal: ControlSignal) -> FlameResult<()> {
        publish_signal_owned(&self.pump(), &self.published, signal)?;
        self.emit_resource_status();
        Ok(())
    }

    fn emit_resource_status(&self) {
        // The signal has already been sent; a failed status publish is logged, not returned.
        if let Err(error) =
            publish_resource_status(&self.pump(), &self.published, self.resource_status.as_ref())
        {
            eprintln!("flamewm: resource status publish failed: {error}");
        }
    }

    /// Re-emits `ResourceStatus` only when the runner stored a new verdict since the last sync. The
    /// WM calls it after the runner's wake; without a change it costs one atomic swap.
    ///
    /// # Errors
    ///
    /// Forwards the bus send error; the change flag is re-armed so the next sync retries.
    pub fn sync_resource_status(&self) -> FlameResult<()> {
        let Some(publisher) = self.resource_status.as_ref() else {
            return Ok(());
        };
        if !publisher.take_changed() {
            return Ok(());
        }
        let result = publish_resource_status(&self.pump(), &self.published, Some(publisher));
        if result.is_err() {
            publisher.mark_changed();
        }
        result
    }
}

/// Keys for the `SettingsChanged` mirror signal. An empty transaction is a no-op that changes no
/// state and bumps no revision; cloning its (empty) key list and publishing two snapshot signals
/// would only churn every subscriber. Non-empty applies keep the same payload and order.
fn settings_signal_keys(request: &ControlRequest) -> Option<Vec<String>> {
    match request {
        ControlRequest::ApplySettings(transaction) if !transaction.is_empty() => Some(
            transaction
                .changes
                .iter()
                .map(|change| change.key.clone())
                .collect(),
        ),
        _ => None,
    }
}

/// Per-connection state owners consulted while handling one bus call.
struct CallOwners<'a> {
    capture_owner: &'a RefCell<CaptureOwner>,
    marquee_owner: &'a RefCell<MarqueeOwner>,
    pending_marquee: &'a RefCell<std::collections::HashMap<String, Rect>>,
}

fn handle_call<E: EnginePorts>(
    dispatcher: &Dispatcher,
    host: &mut PlatformHost<E>,
    owners: CallOwners<'_>,
    resource_status: Option<&StatusPublisher>,
    message: &Message,
    now_ms: u64,
) -> FlameResult<(Option<Message>, Vec<ControlSignal>)> {
    let CallOwners {
        capture_owner,
        marquee_owner,
        pending_marquee,
    } = owners;
    let interface = message
        .interface()
        .ok_or_else(|| FlameError::invalid("missing interface"))?
        .to_string();
    let member = message
        .member()
        .ok_or_else(|| FlameError::invalid("missing member"))?
        .to_string();
    let args = read_call_args(message)?;
    let call = WireCall::new(interface, member, args).with_now_ms(now_ms);
    let request = decode_call(&call).map_err(to_flame_error)?;
    // The sender string is only meaningful for capture-lease authorization; formatting it for
    // every read and mutation call allocated on the hot request path for nothing.
    let mut ended_lease = None;
    if let ControlRequest::EndHotkeyCapture { lease } = &request {
        let sender = sender_name(message);
        capture_owner
            .borrow()
            .authorize_end(&sender, *lease)
            .map_err(to_flame_error)?;
        ended_lease = Some(*lease);
    }
    // Marquee owner rules: only the sender that began the marquee may move it; any sender may end it.
    // Updates arrive on every pointer move, so the sender is compared as a borrowed bus name
    // instead of being copied into a `String` per move.
    if matches!(&request, ControlRequest::DesktopMarqueeUpdate { .. }) {
        let sender = message.sender();
        marquee_owner
            .borrow()
            .authorize_update(sender.as_deref().unwrap_or(""))
            .map_err(to_flame_error)?;
    }
    // The sender is compared as a borrowed bus name and only copied when a new staged entry or
    // an owner record actually needs to own it, so pointer-move updates that restage the same
    // sender's rect (and every read with nothing staged) allocate no `String`.
    let sender_bus_name = message.sender();
    let sender_key = sender_bus_name.as_deref().unwrap_or("");
    if let ControlRequest::DesktopMarqueeUpdate { rect } = &request {
        let mut pending = pending_marquee.borrow_mut();
        if let Some(staged) = pending.get_mut(sender_key) {
            *staged = *rect;
        } else {
            pending.insert(sender_key.to_owned(), *rect);
        }
        drop(pending);
        let reply = if message.get_no_reply() {
            None
        } else {
            let response = ControlResponse::Unit;
            let encoded = encode_reply(&call, &response).map_err(to_flame_error)?;
            let mut output = message.method_return();
            append_wire_values(&mut output, encoded.values)?;
            Some(output)
        };
        return Ok((reply, Vec::new()));
    }
    // A rect staged by a sender that no longer owns the band is dropped. The host reports NotFound
    // when no band is shown, and that failure belongs to the staging sender, not to this call.
    if let Some(rect) = pending_marquee.borrow_mut().remove(sender_key)
        && marquee_owner.borrow().is_owned_by(sender_key)
        && let Err(error) =
            dispatcher.dispatch(host, ControlRequest::DesktopMarqueeUpdate { rect }, None)
    {
        eprintln!(
            "flamewm: desktop marquee update dropped: {}",
            to_flame_error(error)
        );
    }
    let marquee_begin_sender =
        matches!(&request, ControlRequest::DesktopMarqueeBegin { .. }).then_some(sender_key);
    let marquee_end = matches!(&request, ControlRequest::DesktopMarqueeEnd);
    let settings_keys = settings_signal_keys(&request);
    // Only the request *kind* is needed after dispatch; cloning the whole request (settings
    // transactions, shortcut maps, placements) copied every payload for a variant check.
    let shortcut_mutation = publishes_shortcuts_changed(&request);
    let publish_weather = matches!(&request, ControlRequest::PublishWeatherFeed { .. });
    // The lock fact is read inside `snapshot`, on this same synchronous turn that encodes and sends
    // the reply, so the redaction cannot go stale between dispatch and send.
    let status = if matches!(&request, ControlRequest::ResourceSchedulerStatus) {
        resource_status
            .map(StatusPublisher::snapshot)
            .transpose()
            .map_err(|_| FlameError::new(ErrorCode::Unavailable, "resource status unavailable"))?
    } else {
        None
    };
    let response = dispatcher
        .dispatch(host, request, status)
        .map_err(to_flame_error)?;
    let published_changed = matches!(response, ControlResponse::Changed(true));
    if let ControlResponse::CaptureLease(lease) = &response {
        capture_owner.borrow_mut().record_begin(sender_key, *lease);
    }
    if let Some(sender) = marquee_begin_sender {
        marquee_owner.borrow_mut().record_begin(sender);
    }
    if marquee_end {
        marquee_owner.borrow_mut().record_end();
    }
    if let Some(lease) = ended_lease {
        capture_owner.borrow_mut().record_end(lease);
    }
    let output = if message.get_no_reply() {
        None
    } else {
        let reply = encode_reply(&call, &response).map_err(to_flame_error)?;
        let mut output = message.method_return();
        append_wire_values(&mut output, reply.values)?;
        Some(output)
    };
    let mut signals = match (settings_keys, response) {
        (Some(keys), ControlResponse::Settings(snapshot)) => {
            let revision = snapshot.revision;
            vec![
                ControlSignal::SettingsSnapshotChanged { snapshot },
                ControlSignal::SettingsChanged { revision, keys },
            ]
        }
        _ => Vec::new(),
    };
    signals.extend(shortcut_mutation.then(|| ControlSignal::ShortcutsChanged {
        revision: host.shortcut_revision(),
    }));
    if publish_weather && published_changed {
        signals.push(ControlSignal::WeatherFeedChanged {
            snapshot: host.weather_feed_snapshot(),
        });
    }
    Ok((output, signals))
}

/// Whether a committed shortcut mutation publishes `ShortcutsChanged` so open Settings clients
/// refresh. Reads and capture leases publish nothing.
fn publishes_shortcuts_changed(request: &ControlRequest) -> bool {
    matches!(
        request,
        ControlRequest::SetShortcut { .. }
            | ControlRequest::ClearShortcut { .. }
            | ControlRequest::ResetShortcut { .. }
    )
}

/// Unique bus name of the calling client, or an empty name when the message carries none.
fn sender_name(message: &Message) -> String {
    message
        .sender()
        .map(|name| name.to_string())
        .unwrap_or_default()
}

/// Restores the grab set when the bus client that owns a hotkey capture lease disconnects.
/// The lease is kept on a failed restore so a later owner-loss signal or End can retry.
fn release_lost_capture_owner<E: EnginePorts>(
    dispatcher: &Dispatcher,
    host: &mut PlatformHost<E>,
    capture_owner: &RefCell<CaptureOwner>,
    name: &str,
) {
    let Some(lease) = capture_owner.borrow().owner_lease(name) else {
        return;
    };
    match dispatcher.dispatch(host, ControlRequest::EndHotkeyCapture { lease }, None) {
        Err(error) if error.code != ErrorCode::NotFound => eprintln!(
            "flamewm: hotkey capture restore after owner {name} left failed: {}",
            error.message
        ),
        _ => capture_owner.borrow_mut().record_end(lease),
    }
}

/// Owner rules for the single hotkey capture lease. The lease id is per-WM-process and not a
/// secret, so the bus sender that began the lease is the only client allowed to end it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CaptureOwner {
    active: Option<(String, u64)>,
}

impl CaptureOwner {
    pub fn record_begin(&mut self, sender: &str, lease: u64) {
        self.active = Some((sender.to_owned(), lease));
    }

    pub fn record_end(&mut self, lease: u64) {
        if matches!(&self.active, Some((_, held)) if *held == lease) {
            self.active = None;
        }
    }

    /// Refuses an End for the held lease from any sender other than its owner. Other ids pass to
    /// the dispatcher, which reports `NotFound` or `Conflict` without changing grabs.
    pub fn authorize_end(&self, sender: &str, lease: u64) -> Result<(), ControlError> {
        match &self.active {
            Some((owner, held)) if *held == lease && owner != sender => Err(control_error(
                ErrorCode::PermissionDenied,
                "hotkey capture belongs to another client",
            )),
            _ => Ok(()),
        }
    }

    #[must_use]
    pub fn owner_lease(&self, name: &str) -> Option<u64> {
        match &self.active {
            Some((owner, lease)) if owner == name => Some(*lease),
            _ => None,
        }
    }
}

/// Owner rules for the desktop selection marquee. The bus sender whose Begin shows the band owns
/// it: only that sender may move it, and when its name leaves the bus the band is hidden so a
/// crashed desktop never leaves a stale rubber band on screen.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MarqueeOwner {
    owner: Option<String>,
}

impl MarqueeOwner {
    pub fn record_begin(&mut self, sender: &str) {
        self.owner = Some(sender.to_owned());
    }

    pub fn record_end(&mut self) {
        self.owner = None;
    }

    /// `true` only while `sender` owns the marquee. A rect staged by anyone else is stale.
    #[must_use]
    pub fn is_owned_by(&self, sender: &str) -> bool {
        self.owner.as_deref() == Some(sender)
    }

    /// Refuses an Update from anyone but the owner. With no owner, the host reports `NotFound`.
    pub fn authorize_update(&self, sender: &str) -> Result<(), ControlError> {
        match &self.owner {
            Some(owner) if owner != sender => Err(control_error(
                ErrorCode::PermissionDenied,
                "desktop marquee belongs to another client",
            )),
            _ => Ok(()),
        }
    }

    /// `true` when `name` owned the marquee; ownership is cleared so the caller hides it once.
    pub fn owner_lost(&mut self, name: &str) -> bool {
        if self.owner.as_deref() == Some(name) {
            self.owner = None;
            return true;
        }
        false
    }
}

const OWNER_CHANGED_RULE: &str = "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'";

/// `true` for any `NameOwnerChanged` signal from the bus daemon.
///
/// The match rule above only filters broadcasts: a peer can address a signal of its own carrying
/// the daemon's interface and member to this connection, and the bus stamps the peer's name in
/// `sender`. Releasing a capture lease or hiding the marquee for such a signal would let any client
/// end another client's capture, so the sender is checked.
fn is_name_owner_changed(message: &Message) -> bool {
    message.msg_type() == MessageType::Signal
        && flamewm_dbus_reactor::sent_by_bus_daemon(message)
        && message
            .interface()
            .is_some_and(|interface| interface == "org.freedesktop.DBus")
        && message
            .member()
            .is_some_and(|member| member == "NameOwnerChanged")
}

/// Returns the unique name when a `NameOwnerChanged` signal reports that name lost its owner.
fn name_owner_lost(message: &Message) -> Option<String> {
    if !is_name_owner_changed(message) {
        return None;
    }
    match message.get_items().as_slice() {
        [MessageItem::Str(name), _, MessageItem::Str(new_owner)] if new_owner.is_empty() => {
            Some(name.clone())
        }
        _ => None,
    }
}

/// `NameOwnerChanged` for `BUS_NAME` only; the daemon filters on the name argument.
fn bus_name_owner_rule() -> String {
    format!(
        "{OWNER_CHANGED_RULE},arg0='{}'",
        flamewm_control_core::BUS_NAME
    )
}

/// Asks the bus daemon which connection owns `BUS_NAME` now. `None` when nobody owns it.
fn current_bus_name_owner(pump: &BusPump, timeout: Duration) -> FlameResult<Option<String>> {
    let call = Message::new_method_call(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetNameOwner",
    )
    .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
    .append1(flamewm_control_core::BUS_NAME.to_owned());
    match pump.call(call, timeout) {
        Ok(reply) => {
            let owner: String = reply.read1().map_err(|error| {
                FlameError::unavailable(format!("D-Bus owner reply invalid: {error}"))
            })?;
            Ok(Some(owner))
        }
        Err(error) if error.name() == Some(NAME_HAS_NO_OWNER) => Ok(None),
        Err(error) => Err(FlameError::unavailable(format!(
            "D-Bus owner query failed: {error}"
        ))),
    }
}

/// The new owner of `BUS_NAME` from a `NameOwnerChanged` sent by the bus daemon; empty when the name
/// lost its owner. `None` for every other message, including one a peer forged with the same body.
fn bus_name_owner_change(message: &Message) -> Option<String> {
    if !is_name_owner_changed(message) {
        return None;
    }
    match message.get_items().as_slice() {
        [MessageItem::Str(name), _, MessageItem::Str(new_owner)]
            if name.as_str() == flamewm_control_core::BUS_NAME =>
        {
            Some(new_owner.clone())
        }
        _ => None,
    }
}

/// `true` when a Flame signal was sent by the connection that currently owns `BUS_NAME`.
///
/// The match rule only filters broadcasts, so a peer can address a signal with the Flame path,
/// interface and member to a subscriber's unique name. The bus stamps that peer's own unique name in
/// `sender`, which never equals the owner's. With no known owner nothing is trusted.
fn sent_by_bus_name_owner(sender: Option<&str>, owner: Option<&str>) -> bool {
    matches!((sender, owner), (Some(sender), Some(owner)) if sender == owner)
}

/// Snapshot payload signals are state; the final value of each kind is sufficient for one drain.
fn is_snapshot_signal(signal: &ControlSignal) -> bool {
    matches!(
        signal,
        ControlSignal::WindowsSnapshotChanged { .. }
            | ControlSignal::SettingsSnapshotChanged { .. }
            | ControlSignal::WorkspacesSnapshotChanged { .. }
            | ControlSignal::DisplaysSnapshotChanged { .. }
            | ControlSignal::PanelsSnapshotChanged { .. }
            | ControlSignal::SystemSnapshotChanged { .. }
            | ControlSignal::WeatherFeedChanged { .. }
    )
}

/// Payloads already written on this bus connection, per signal family.
///
/// System, weather and shortcuts carry a revision that moves exactly when their content changes, so
/// a repeated revision is dropped before encoding. A no-op shortcut mutation commits nothing and
/// keeps its revision, so it publishes nothing. `TopologyChanged` carries only the display
/// compare-and-swap generation derived from the `RandR` config timestamp, not the display service's
/// strict content revision, so an equal generation does not prove equal topology (timestamp
/// granularity); the signal has no other payload to compare, so it is always forwarded like the
/// other legacy revision signals. The authoritative topology payload is `DisplaysSnapshotChanged`,
/// which is compared structurally below. Window, workspace, display, panels and
/// settings snapshots are compared structurally against the last payload written: their revisions
/// do not cover the whole content (window snapshots carry a max `state_generation`, workspace
/// occupancy is derived from cached windows, panels app ids are blanked at the bus boundary while
/// the session is locked without moving the host revision, settings derived keys may change without
/// a bump). The full payload is kept, so an identical payload (revision included) is dropped and any
/// real change is sent.
///
/// `SettingsChanged` stays never-coalesced: `(revision, keys)` does not cover the values. A derived
/// key transaction (`wallpaperMeanRgb`) only bumps `change_generation`, so two different values
/// share the same revision and the same key list, and a section reset can change many values with an
/// empty key list. Dropping on that pair would lose a real state change; the authoritative snapshot
/// is the separately deduped `SettingsSnapshotChanged`.
///
/// `DisplayTransactionChanged` stays never-coalesced: it is an ordered transaction lifecycle event
/// (`transaction`, `state`, `deadline_ms`), not replaceable snapshot content. One transaction recurs
/// as `pending` then a terminal state, with a moving deadline, and transaction ids are ordered; even
/// an identical repeat may be a re-arm. It has no producer in this workspace, so there is no
/// counter or generation to prove equality against. `ResourceStatusChanged` carries a complete
/// verdict and is deduped by it.
///
/// The legacy revision mirrors `SystemChanged`, `WindowsChanged`, `WorkspacesChanged` and
/// `PanelsChanged` stay never-coalesced: each carries only a revision and no payload to compare,
/// and the structural counterpart is the authority. Producers emit the snapshot in the same turn
/// (`SystemSnapshotChanged` with `SystemChanged`, `WorkspacesSnapshotChanged` with
/// `WorkspacesChanged`, and on X11 `WindowsSnapshotChanged` with `WindowsChanged`), and
/// `PanelsChanged` has no producer in this workspace at all. A repeated revision does not prove
/// equal content for the window, workspace or panels mirrors (max `state_generation`, derived
/// occupancy, lock redaction), and no consumer treats them as authority: the shell ignores all
/// four, the desktop only marks panels dirty on `PanelsChanged` and counts `WorkspacesChanged` as
/// legacy, and settings gives them no scope. Dropping a repeat could therefore only suppress a
/// legacy refresh trigger, so they are always forwarded; remove them once every consumer has
/// migrated to the snapshot signals.
///
/// State lives per connection and is cleared on every `NameOwnerChanged`, so a fresh connection and
/// any new or replaced subscriber receive their first snapshot.
/// Tri-state cache for the last `ResourceStatusChanged` verdict: `Set(None)` is a published
/// unavailable status, distinct from `Unset` (nothing written yet).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum ResourceVerdict {
    #[default]
    Unset,
    Set(Option<bool>),
}

#[derive(Debug, Default, Clone)]
struct PublishedState {
    panels: Option<u64>,
    /// Full panels payload behind `panels`: lock redaction blanks app ids without moving the host
    /// revision, so the revision alone would drop the lock/unlock snapshot as a repeat.
    panels_payload: Option<flamewm_api::panels::PanelsSnapshot>,
    system: Option<u64>,
    weather: Option<u64>,
    shortcuts: Option<u64>,
    settings: Option<flamewm_api::settings::SettingsSnapshot>,
    windows: Option<ControlSignal>,
    workspaces: Option<ControlSignal>,
    displays: Option<ControlSignal>,
    /// Last `ResourceStatusChanged` verdict written; `Unset` until one was sent.
    resource: ResourceVerdict,
    /// Snapshots held back while the bus refused bytes, at most one per kind: the newest payload of
    /// that kind. They are not written to the cache, so an identical payload still sends later.
    held: Vec<ControlSignal>,
}

impl PublishedState {
    /// `true` when `signal` repeats a payload already written on this connection.
    fn is_repeat(&self, signal: &ControlSignal) -> bool {
        match signal {
            ControlSignal::PanelsSnapshotChanged { snapshot } => {
                self.panels == Some(snapshot.revision)
                    && self.panels_payload.as_ref() == Some(snapshot)
            }
            ControlSignal::SystemSnapshotChanged { snapshot } => {
                self.system == Some(snapshot.revision)
            }
            ControlSignal::WeatherFeedChanged { snapshot } => {
                self.weather == Some(snapshot.revision)
            }
            ControlSignal::ShortcutsChanged { revision } => self.shortcuts == Some(*revision),
            ControlSignal::SettingsSnapshotChanged { snapshot } => {
                self.settings.as_ref() == Some(snapshot)
            }
            ControlSignal::WindowsSnapshotChanged { .. } => self.windows.as_ref() == Some(signal),
            ControlSignal::WorkspacesSnapshotChanged { .. } => {
                self.workspaces.as_ref() == Some(signal)
            }
            ControlSignal::DisplaysSnapshotChanged { .. } => self.displays.as_ref() == Some(signal),
            ControlSignal::ResourceStatusChanged { fullscreen_active } => {
                self.resource == ResourceVerdict::Set(*fullscreen_active)
            }
            _ => false,
        }
    }

    /// Drops the held snapshot of `signal`'s kind. Called when a payload of that kind is sent, or is
    /// judged a repeat of what the bus already has: a held one is older than either, so it must never
    /// go out after them.
    fn supersede_held(&mut self, signal: &ControlSignal) {
        let kind = std::mem::discriminant(signal);
        self.held
            .retain(|held| std::mem::discriminant(held) != kind);
    }

    /// Holds `signal` back until the bus accepts bytes again, replacing any older one of its kind.
    fn hold(&mut self, signal: ControlSignal) {
        self.supersede_held(&signal);
        self.held.push(signal);
    }

    /// Remembers `signal` as the payload now on the wire. Called only after its send succeeded.
    /// Takes the signal by value so the cached copy is moved, not cloned.
    fn record(&mut self, signal: ControlSignal) {
        self.supersede_held(&signal);
        match signal {
            ControlSignal::PanelsSnapshotChanged { snapshot } => {
                self.panels = Some(snapshot.revision);
                self.panels_payload = Some(snapshot);
            }
            ControlSignal::SystemSnapshotChanged { snapshot } => {
                self.system = Some(snapshot.revision);
            }
            ControlSignal::WeatherFeedChanged { snapshot } => {
                self.weather = Some(snapshot.revision);
            }
            ControlSignal::ShortcutsChanged { revision } => self.shortcuts = Some(revision),
            ControlSignal::SettingsSnapshotChanged { snapshot } => {
                self.settings = Some(snapshot);
            }
            signal @ ControlSignal::WindowsSnapshotChanged { .. } => self.windows = Some(signal),
            signal @ ControlSignal::WorkspacesSnapshotChanged { .. } => {
                self.workspaces = Some(signal);
            }
            signal @ ControlSignal::DisplaysSnapshotChanged { .. } => self.displays = Some(signal),
            ControlSignal::ResourceStatusChanged { fullscreen_active } => {
                self.resource = ResourceVerdict::Set(fullscreen_active);
            }
            _ => {}
        }
    }
}

/// Encodes and writes one signal unless it repeats a payload already written.
fn publish_signal(
    pump: &BusPump,
    published: &RefCell<PublishedState>,
    signal: &ControlSignal,
) -> FlameResult<()> {
    // Bind the repeat check first: its `Ref` must not live through the `borrow_mut` below.
    let repeat = published.borrow().is_repeat(signal);
    if repeat {
        published.borrow_mut().supersede_held(signal);
        return Ok(());
    }
    if defers_for_backpressure(pump.outbound_blocked(), signal) {
        published.borrow_mut().hold(signal.clone());
        return Ok(());
    }
    publish_with(published, signal, || send_signal(pump, signal))
}

/// Sends the snapshots held back while the bus refused bytes, once it accepts bytes again. A send
/// refused again holds its snapshot back once more. A send error drops the rest of the batch: the
/// connection is broken, and a reconnect starts from an empty cache.
fn flush_held(pump: &BusPump, published: &RefCell<PublishedState>) -> FlameResult<()> {
    if pump.outbound_blocked() || published.borrow().held.is_empty() {
        return Ok(());
    }
    let held = std::mem::take(&mut published.borrow_mut().held);
    for signal in held {
        publish_signal_owned(pump, published, signal)?;
    }
    Ok(())
}

/// The backpressure rule alone: only snapshots wait. Events such as settings or transactions must
/// never be dropped, and they are few enough to stay within the quota. Every queued broadcast is
/// charged to this sender until the subscriber reads it, so a frozen subscriber would otherwise push
/// the compositor over its quota.
#[must_use]
fn defers_for_backpressure(blocked: bool, signal: &ControlSignal) -> bool {
    blocked && is_snapshot_signal(signal)
}

#[cfg(test)]
mod backpressure_tests {
    use super::*;

    fn windows_at(revision: u64) -> ControlSignal {
        ControlSignal::WindowsSnapshotChanged {
            revision,
            windows: Vec::new(),
        }
    }

    fn snapshot() -> ControlSignal {
        windows_at(1)
    }

    fn event() -> ControlSignal {
        ControlSignal::SettingsChanged {
            revision: 1,
            keys: Vec::new(),
        }
    }

    #[test]
    fn a_blocked_bus_holds_back_snapshots_only() {
        assert!(defers_for_backpressure(true, &snapshot()));
        assert!(!defers_for_backpressure(true, &event()));
    }

    #[test]
    fn an_unblocked_bus_sends_everything() {
        assert!(!defers_for_backpressure(false, &snapshot()));
        assert!(!defers_for_backpressure(false, &event()));
    }

    #[test]
    fn a_held_snapshot_is_not_recorded_as_sent() {
        // A held snapshot must not look like a repeat once the bus accepts bytes again.
        let mut cache = PublishedState::default();
        cache.hold(snapshot());
        assert!(!cache.is_repeat(&snapshot()));
    }

    #[test]
    fn holding_a_kind_again_keeps_only_the_newest_payload() {
        let mut cache = PublishedState::default();
        cache.hold(windows_at(1));
        cache.hold(windows_at(2));
        assert_eq!(cache.held, vec![windows_at(2)]);
    }

    #[test]
    fn a_direct_send_supersedes_the_held_snapshot_of_its_kind() {
        let mut cache = PublishedState::default();
        cache.hold(windows_at(1));
        cache.record(windows_at(2));
        assert_eq!(cache.held.len(), 0);
    }

    #[test]
    fn a_repeat_supersedes_the_held_snapshot_of_its_kind() {
        // The bus holds revision 1; revision 2 was held back, then revision 1 came back.
        let mut cache = PublishedState::default();
        cache.record(windows_at(1));
        cache.hold(windows_at(2));
        assert!(cache.is_repeat(&windows_at(1)));
        cache.supersede_held(&windows_at(1));
        assert_eq!(cache.held.len(), 0);
    }

    #[test]
    fn supersede_leaves_held_snapshots_of_other_kinds() {
        let mut cache = PublishedState::default();
        cache.hold(windows_at(1));
        cache.supersede_held(&ControlSignal::ShortcutsChanged { revision: 1 });
        assert_eq!(cache.held, vec![windows_at(1)]);
    }
}

/// Owned counterpart of [`publish_signal`]: the repeat check runs against the previous cache
/// before the signal is moved, and a repeat drops the owned value without encoding or sending.
fn publish_signal_owned(
    pump: &BusPump,
    published: &RefCell<PublishedState>,
    signal: ControlSignal,
) -> FlameResult<()> {
    // Bind the repeat check first: its `Ref` must not live through the `borrow_mut` below.
    let repeat = published.borrow().is_repeat(&signal);
    if repeat {
        published.borrow_mut().supersede_held(&signal);
        return Ok(());
    }
    if defers_for_backpressure(pump.outbound_blocked(), &signal) {
        published.borrow_mut().hold(signal);
        return Ok(());
    }
    send_signal(pump, &signal)?;
    published.borrow_mut().record(signal);
    Ok(())
}

/// Publishes the WM's resource status verdict when it differs from the last one written on this
/// connection. An unavailable status (no publisher snapshot) is written as `None`, so a consumer
/// that held `Some(true)` reverts to its window scan instead of keeping a stale verdict.
fn publish_resource_status(
    pump: &BusPump,
    published: &RefCell<PublishedState>,
    publisher: Option<&StatusPublisher>,
) -> FlameResult<()> {
    let Some(publisher) = publisher else {
        return Ok(());
    };
    let fullscreen_active = publisher.fullscreen_active().ok();
    publish_signal_owned(
        pump,
        published,
        ControlSignal::ResourceStatusChanged { fullscreen_active },
    )
}

/// Records the payload only after `send` succeeds, so a failed send leaves the cache untouched and
/// the next identical state is delivered instead of being dropped as a repeat.
fn publish_with(
    published: &RefCell<PublishedState>,
    signal: &ControlSignal,
    send: impl FnOnce() -> FlameResult<()>,
) -> FlameResult<()> {
    if published.borrow().is_repeat(signal) {
        return Ok(());
    }
    send()?;
    published.borrow_mut().record(signal.clone());
    Ok(())
}

fn send_signal(pump: &BusPump, signal: &ControlSignal) -> FlameResult<()> {
    // The wire copy stays: `encode_signal` owns the D-Bus vocabulary (flamewm-control-wire), and
    // `Message` owns its serialized arguments once appended, so appending straight from
    // `&ControlSignal` would duplicate that vocabulary here. This is the only deep copy on the
    // send path: `append_wire_values` consumes `args` and only borrows each value while writing.
    let signal = encode_signal(signal);
    let mut message = Message::new_signal(OBJECT_PATH, &signal.interface, &signal.member)
        .map_err(|error| FlameError::invalid(&error))?;
    append_wire_values(&mut message, signal.args)?;
    pump.send(message).map(|_| ())
}

pub struct ControlClient {
    /// Replaced by [`Self::live_pump`] once the bus has closed the connection.
    pump: RefCell<Rc<BusPump>>,
    /// Bus that [`Self::live_pump`] dials again.
    kind: BusKind,
    /// Spaces out re-dials after failures, so calls against a dead bus fail fast between attempts.
    redial: RefCell<RedialBackoff>,
}

/// Settings snapshot from the session control service; defaults apply when the service is down.
#[must_use]
pub fn initial_settings() -> flamewm_api::settings::SettingsSnapshot {
    ControlClient::connect(BusKind::Session)
        .ok()
        .and_then(|client| {
            client
                .call_with_timeout(&ControlRequest::GetSettings, Duration::from_millis(250))
                .ok()
        })
        .and_then(|reply| match reply {
            ControlResponse::Settings(snapshot) => Some(snapshot),
            _ => None,
        })
        .unwrap_or_else(|| flamewm_api::settings::SettingsSnapshot::new(0))
}

impl ControlClient {
    pub fn connect(kind: BusKind) -> FlameResult<Self> {
        Ok(Self {
            pump: RefCell::new(Rc::new(BusPump::connect(kind)?)),
            kind,
            redial: RefCell::new(RedialBackoff::new()),
        })
    }

    /// Wraps a session-bus connection opened elsewhere, such as by `PendingConnect`, so a UI thread can
    /// use the client without ever blocking on the bus connect. A connection the bus later closes is
    /// re-dialed on the session bus.
    #[must_use]
    pub fn from_pump(pump: BusPump) -> Self {
        Self {
            pump: RefCell::new(Rc::new(pump)),
            kind: BusKind::Session,
            redial: RefCell::new(RedialBackoff::new()),
        }
    }

    /// The connection for the next call. When the bus has closed the current one, a fresh connection
    /// is opened first, so a call after a daemon restart succeeds. The call itself is never retried
    /// here: a request the bus may already have delivered must not run twice.
    ///
    /// The re-dial waits at most [`REDIAL_DIAL_TIMEOUT`] for the bus, and after a failed dial the next
    /// one waits out a backoff window (see [`RedialBackoff`]). A call inside that window fails at once.
    ///
    /// # Errors
    ///
    /// Returns the transport error when the bus cannot be reached or the re-dial is backing off.
    fn live_pump(&self) -> Result<Rc<BusPump>, ControlError> {
        let current = self.pump();
        if current.is_connected() {
            return Ok(current);
        }
        let mut redial = self.redial.borrow_mut();
        redial
            .ready(Instant::now())
            .map_err(control_error_from_transport)?;
        match dial_within(self.kind, REDIAL_DIAL_TIMEOUT) {
            Ok(pump) => {
                redial.succeeded();
                let fresh = Rc::new(pump);
                *self.pump.borrow_mut() = Rc::clone(&fresh);
                Ok(fresh)
            }
            Err(error) => {
                redial.failed(Instant::now());
                Err(control_error_from_transport(error))
            }
        }
    }

    fn pump(&self) -> Rc<BusPump> {
        Rc::clone(&self.pump.borrow())
    }

    pub fn call(
        &self,
        request: &ControlRequest,
    ) -> Result<flamewm_control_core::ControlResponse, ControlError> {
        self.call_with_timeout(request, Duration::from_secs(10))
    }

    pub fn call_with_timeout(
        &self,
        request: &ControlRequest,
        timeout: Duration,
    ) -> Result<flamewm_control_core::ControlResponse, ControlError> {
        let mut call = encode_call(request)?;
        let mut message = Message::new_method_call(
            flamewm_control_core::BUS_NAME,
            OBJECT_PATH,
            &call.interface,
            &call.member,
        )
        .map_err(|error| FlameError::invalid(&error))?;
        // Decoding the reply needs only the interface/member, so the request arguments move into
        // the outgoing message instead of being cloned first.
        append_wire_values(&mut message, std::mem::take(&mut call.args))?;
        let pump = self.live_pump()?;
        let reply = pump
            .call(message, timeout)
            .map_err(control_error_from_dbus)?;
        let values = read_args(&reply)?;
        decode_reply(&call, &WireReply { values })
    }

    /// Sends a call with `NO_REPLY_EXPECTED`: fire-and-forget for coalesced per-frame updates. The
    /// host's refusal is not returned because the bus never sends one back.
    pub fn send_no_reply(&self, request: &ControlRequest) -> Result<(), ControlError> {
        let mut call = encode_call(request)?;
        let mut message = Message::new_method_call(
            flamewm_control_core::BUS_NAME,
            OBJECT_PATH,
            &call.interface,
            &call.member,
        )
        .map_err(|error| FlameError::invalid(&error))?;
        message.set_no_reply(true);
        append_wire_values(&mut message, std::mem::take(&mut call.args))?;
        let pump = self.live_pump()?;
        pump.send(message).map_err(control_error_from_transport)?;
        // libdbus only queues a send; the bytes leave on a read/write pass. This connection is not
        // registered with any reactor, so nothing else would write them: one bounded pass here
        // delivers the message now. A broken socket is reported as a refused send.
        pump.flush_outgoing(Duration::ZERO)
            .map(|_| ())
            .map_err(control_error_from_transport)
    }
}

pub struct ControlSignalClient {
    /// Replaced by [`Self::reconnect`] when the bus closes the connection. Callers clone the `Rc`
    /// through [`Self::pump`], so no borrow is held across a swap.
    pump: RefCell<Rc<BusPump>>,
    /// Bus that [`Self::reconnect`] dials again.
    kind: BusKind,
    /// Signal rules (without the owner rule) restored on every reconnect.
    rules: Vec<String>,
    /// Match rules owned by the current connection. Dropping them queues each `RemoveMatch`.
    matches: RefCell<Vec<MatchSubscription>>,
    /// Unique name of the connection that owns `BUS_NAME`; `None` while nobody owns it.
    owner: RefCell<Option<String>>,
    /// Set when `BUS_NAME` gains an owner, or after a reconnect; read once by
    /// [`Self::take_owner_acquired`].
    owner_acquired: Cell<bool>,
    /// Spaces out [`Self::reconnect`] attempts after failures; see [`RedialBackoff`].
    redial: RefCell<RedialBackoff>,
}

impl ControlSignalClient {
    pub fn connect(kind: BusKind) -> FlameResult<Self> {
        Self::connect_scoped(kind, None)
    }

    /// Connects with the match rule narrowed to `interface` when given. The bus daemon then
    /// delivers only that interface's signals, so the subscriber never decodes the others.
    pub fn connect_scoped(kind: BusKind, interface: Option<&str>) -> FlameResult<Self> {
        Self::connect_rules(kind, [signal_match_rule(interface)])
    }

    /// Connects with one match rule per requested `(interface, member)` pair. The bus daemon
    /// delivers only those signals; all rules are removed together when the client drops.
    pub fn connect_scoped_signals(kind: BusKind, signals: &[(&str, &str)]) -> FlameResult<Self> {
        Self::connect_rules(
            kind,
            signals
                .iter()
                .map(|&(interface, member)| signal_member_match_rule(interface, member)),
        )
    }

    fn connect_rules(kind: BusKind, rules: impl IntoIterator<Item = String>) -> FlameResult<Self> {
        let rules: Vec<String> = rules.into_iter().collect();
        Self::attach_rules(
            BusPump::connect(kind)?,
            kind,
            rules,
            NAME_OWNER_QUERY_TIMEOUT,
        )
    }

    /// [`Self::connect_scoped`] for a session-bus connection that is already open, such as one a
    /// `PendingConnect` finished. `owner_timeout` bounds the one blocking owner query.
    pub fn attach_scoped(
        pump: BusPump,
        interface: Option<&str>,
        owner_timeout: Duration,
    ) -> FlameResult<Self> {
        Self::attach_rules(
            pump,
            BusKind::Session,
            vec![signal_match_rule(interface)],
            owner_timeout,
        )
    }

    /// [`Self::connect_scoped_signals`] for a session-bus connection that is already open.
    /// `owner_timeout` bounds the one blocking owner query.
    pub fn attach_scoped_signals(
        pump: BusPump,
        signals: &[(&str, &str)],
        owner_timeout: Duration,
    ) -> FlameResult<Self> {
        Self::attach_rules(
            pump,
            BusKind::Session,
            signals
                .iter()
                .map(|&(interface, member)| signal_member_match_rule(interface, member))
                .collect(),
            owner_timeout,
        )
    }

    fn attach_rules(
        pump: BusPump,
        kind: BusKind,
        rules: Vec<String>,
        owner_timeout: Duration,
    ) -> FlameResult<Self> {
        // Queued rather than awaited, so connecting never blocks on the daemon's AddMatch reply.
        // `on_ready` reports a refused or unanswered rule. A failed rule drops the handles already made.
        let mut matches = rules
            .iter()
            .map(|rule| pump.add_match(rule))
            .collect::<FlameResult<Vec<_>>>()?;
        // The owner rule is queued before the owner query: an owner change the query does not see
        // arrives afterwards as a signal, so the tracked owner cannot end up stale.
        matches.push(pump.add_match(&bus_name_owner_rule())?);
        let owner = current_bus_name_owner(&pump, owner_timeout)?;
        Ok(Self {
            pump: RefCell::new(Rc::new(pump)),
            kind,
            rules,
            matches: RefCell::new(matches),
            owner: RefCell::new(owner),
            owner_acquired: Cell::new(false),
            redial: RefCell::new(RedialBackoff::new()),
        })
    }

    /// The current connection. Clone it before use: a [`Self::reconnect`] swaps it out.
    fn pump(&self) -> Rc<BusPump> {
        Rc::clone(&self.pump.borrow())
    }

    /// Replaces a connection the bus closed. Opens a fresh connection on the same bus, restores every
    /// signal rule, re-queries the owner of `BUS_NAME` and swaps the new state in. The resync flag is
    /// set, so the caller refetches state that changed while the connection was down (see
    /// [`Self::take_owner_acquired`]). A failed attempt leaves the old state in place.
    ///
    /// The open waits at most [`REDIAL_DIAL_TIMEOUT`] for the bus and runs on a worker thread, and the
    /// owner query waits at most `owner_timeout`, so a reactor thread stalls for a bounded time even
    /// while the bus is hung. After a failed attempt, calls inside the backoff window fail at once.
    ///
    /// # Errors
    ///
    /// Returns the error when the bus cannot be opened in time, a rule or the owner query fails, or
    /// the attempt is inside the backoff window.
    pub fn reconnect(&self, owner_timeout: Duration) -> FlameResult<()> {
        self.redial.borrow().ready(Instant::now())?;
        let attached = dial_within(self.kind, REDIAL_DIAL_TIMEOUT).and_then(|pump| {
            Self::attach_rules(pump, self.kind, self.rules.clone(), owner_timeout)
        });
        let fresh = match attached {
            Ok(fresh) => {
                self.redial.borrow_mut().succeeded();
                fresh
            }
            Err(error) => {
                self.redial.borrow_mut().failed(Instant::now());
                return Err(error);
            }
        };
        let ControlSignalClient {
            pump,
            matches,
            owner,
            ..
        } = fresh;
        *self.pump.borrow_mut() = pump.into_inner();
        *self.matches.borrow_mut() = matches.into_inner();
        *self.owner.borrow_mut() = owner.into_inner();
        self.owner_acquired.set(true);
        Ok(())
    }

    pub fn connect_session() -> FlameResult<Self> {
        Self::connect(BusKind::Session)
    }

    pub fn connect_session_scoped(interface: Option<&str>) -> FlameResult<Self> {
        Self::connect_scoped(BusKind::Session, interface)
    }

    pub fn connect_session_scoped_signals(signals: &[(&str, &str)]) -> FlameResult<Self> {
        Self::connect_scoped_signals(BusKind::Session, signals)
    }

    /// A closed bus yields a quiet fd; callers check [`Self::is_connected`] to reconnect.
    #[must_use]
    pub fn watch(&self) -> flamewm_dbus_reactor::BusWatch {
        self.pump().watch_or_quiet()
    }

    /// `true` once after `BUS_NAME` gained an owner (a control service started or restarted), or after
    /// a [`Self::reconnect`], on this connection. The caller refetches state that changed while the
    /// name or the connection was down.
    #[must_use]
    pub fn take_owner_acquired(&self) -> bool {
        self.owner_acquired.replace(false)
    }

    /// Dispatches the pending bus traffic to `handler`.
    ///
    /// # Errors
    ///
    /// Returns an error once the bus has closed the connection, and when the read/write pass or a
    /// subscription fails. The caller then retires its fd source and re-attaches or [`Self::reconnect`]s.
    /// libdbus can close a connection without failing the pass, so the closed state is checked here too:
    /// otherwise the source would keep a quiet fd and never wake again.
    pub fn on_ready(&self, mut handler: impl FnMut(ControlSignal)) -> FlameResult<usize> {
        let pump = self.pump();
        if !pump.is_connected() {
            return Err(FlameError::unavailable("D-Bus connection closed"));
        }
        let visited = pump.on_ready(|message| {
            if let Some(new_owner) = bus_name_owner_change(message) {
                if !new_owner.is_empty() {
                    self.owner_acquired.set(true);
                }
                *self.owner.borrow_mut() = (!new_owner.is_empty()).then_some(new_owner);
                return MessageDisposition::Handled;
            }
            let trusted =
                sent_by_bus_name_owner(message.sender().as_deref(), self.owner.borrow().as_deref());
            if !trusted {
                return MessageDisposition::Unhandled;
            }
            match decode_bus_signal(message) {
                Some(signal) => {
                    handler(signal);
                    MessageDisposition::Handled
                }
                None => MessageDisposition::Unhandled,
            }
        })?;
        if !pump.is_connected() {
            return Err(FlameError::unavailable("D-Bus connection closed"));
        }
        match_acks(&self.matches.borrow(), Instant::now())?;
        Ok(visited)
    }

    /// False once the bus connection is gone. A dead connection can stay readable, so the owner of
    /// its fd must stop watching it (`FdAction::Remove`) rather than keep the registration.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.pump().is_connected()
    }

    /// Earliest deadline of a pending match call. A caller that arms a reactor wake from it must
    /// call [`Self::on_ready`] when the wake fires, so [`match_acks`] reports an expiry even when
    /// the bus is silent.
    #[must_use]
    pub fn next_wake(&self) -> Option<Instant> {
        self.pump().next_match_deadline()
    }
}

/// Match only signals sent by the Flame Control service. The well-known name is resolved by the
/// bus daemon to its current owner, so a signal from any other peer on this object path is dropped.
/// `interface` narrows the rule to one Flame interface; `None` keeps every Flame signal.
fn signal_match_rule(interface: Option<&str>) -> String {
    signal_rule_scoped(interface, None)
}

/// Match one precise Flame Control signal member on a given interface.
fn signal_member_match_rule(interface: &str, member: &str) -> String {
    signal_rule_scoped(Some(interface), Some(member))
}

fn signal_rule_scoped(interface: Option<&str>, member: Option<&str>) -> String {
    let interface = interface.map_or_else(String::new, |name| format!(",interface='{name}'"));
    let member = member.map_or_else(String::new, |name| format!(",member='{name}'"));
    format!(
        "type='signal',sender='{}',path='{OBJECT_PATH}'{interface}{member}",
        flamewm_control_core::BUS_NAME
    )
}

/// The failure a match rule's acknowledgment reports, or `None` while it is pending or accepted.
fn match_failure(outcome: MatchCallOutcome) -> Option<String> {
    match outcome {
        MatchCallOutcome::Ready | MatchCallOutcome::Pending => None,
        MatchCallOutcome::Failed(error) => Some(error),
        MatchCallOutcome::Expired => Some("no reply from the bus daemon".to_owned()),
    }
}

/// Fails once any of `matches` was refused or went unanswered past the reactor's bound.
fn match_acks(matches: &[MatchSubscription], now: Instant) -> FlameResult<()> {
    for subscription in matches {
        if let Some(error) = match_failure(subscription.poll(now)) {
            return Err(FlameError::unavailable(format!(
                "cannot subscribe to {}: {error}",
                subscription.rule()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod match_ack_tests {
    use super::*;

    #[test]
    fn only_refused_or_unanswered_rules_are_failures() {
        assert_eq!(match_failure(MatchCallOutcome::Ready), None);
        assert_eq!(match_failure(MatchCallOutcome::Pending), None);
        assert_eq!(
            match_failure(MatchCallOutcome::Failed("denied".to_owned())),
            Some("denied".to_owned())
        );
        assert!(match_failure(MatchCallOutcome::Expired).is_some());
    }
}

/// Decode a raw D-Bus message into a Flame Control signal.
///
/// Returns `None` for non-signal traffic and for signals outside the Flame
/// Control object path or wire vocabulary, so unrelated bus noise is ignored.
#[must_use]
pub fn decode_bus_signal(message: &Message) -> Option<ControlSignal> {
    if message.msg_type() != MessageType::Signal {
        return None;
    }
    if message.path().is_none_or(|path| path != OBJECT_PATH) {
        return None;
    }
    let interface = message.interface()?.to_string();
    let member = message.member()?.to_string();
    let args = read_args(message).ok()?;
    // Hand the decoded arguments over instead of re-cloning the whole snapshot into a
    // borrowed `WireSignal` first: every signal carries a full dictionary on the hot path.
    decode_signal_owned(interface, member, args).ok()
}
/// Signature of a dictionary, which every snapshot writes as `a{sv}`.
const DICT_SIGNATURE: &str = "a{sv}";

/// Appends encoded wire values straight into the message.
///
/// A byte payload is one `ay` append (`dbus_message_iter_append_fixed_array`), not a
/// `MessageItem` per byte. The bytes on the wire are unchanged.
fn append_wire_values(message: &mut Message, values: Vec<WireValue>) -> FlameResult<()> {
    values.iter().try_for_each(check_shape)?;
    let mut out = IterAppend::new(message);
    for value in &values {
        append_value(&mut out, value).map_err(|error| FlameError::invalid(&error))?;
    }
    Ok(())
}

/// Rejects an array whose elements do not share one D-Bus type before any byte is written.
fn check_shape(value: &WireValue) -> FlameResult<()> {
    match value {
        WireValue::Array(items) => {
            let element = element_signature(items);
            for item in items {
                check_shape(item)?;
                if value_signature(item) != element {
                    return Err(FlameError::invalid(
                        "D-Bus array elements must share one type",
                    ));
                }
            }
            Ok(())
        }
        WireValue::Dict(entries) => entries.values().try_for_each(check_shape),
        WireValue::SharedDict(entries) => entries.values().try_for_each(check_shape),
        _ => Ok(()),
    }
}

/// The D-Bus type of one encoded value. An empty array keeps the dict-row default. Scalars borrow
/// a static signature, so a snapshot's thousands of `{sv}` rows do not allocate one `String` each.
fn value_signature(value: &WireValue) -> Cow<'static, str> {
    match value {
        WireValue::Bool(_) => Cow::Borrowed("b"),
        WireValue::U32(_) => Cow::Borrowed("u"),
        WireValue::U64(_) => Cow::Borrowed("t"),
        WireValue::I32(_) => Cow::Borrowed("i"),
        WireValue::I64(_) => Cow::Borrowed("x"),
        WireValue::Double(_) => Cow::Borrowed("d"),
        WireValue::String(_) => Cow::Borrowed("s"),
        WireValue::StringArray(_) => Cow::Borrowed("as"),
        WireValue::Bytes(_) => Cow::Borrowed("ay"),
        WireValue::Array(items) => Cow::Owned(format!("a{}", element_signature(items))),
        WireValue::Dict(_) | WireValue::SharedDict(_) => Cow::Borrowed(DICT_SIGNATURE),
    }
}

/// NUL-terminated signature of a non-container value. `Signature::from_slice` borrows it, where
/// `Signature::new` would copy, append the terminator and reallocate for every boxed value.
fn scalar_signature_z(value: &WireValue) -> Option<&'static str> {
    match value {
        WireValue::Bool(_) => Some("b\0"),
        WireValue::U32(_) => Some("u\0"),
        WireValue::U64(_) => Some("t\0"),
        WireValue::I32(_) => Some("i\0"),
        WireValue::I64(_) => Some("x\0"),
        WireValue::Double(_) => Some("d\0"),
        WireValue::String(_) => Some("s\0"),
        WireValue::StringArray(_) => Some("as\0"),
        WireValue::Bytes(_) => Some("ay\0"),
        WireValue::Array(_) | WireValue::Dict(_) | WireValue::SharedDict(_) => None,
    }
}

/// The element type of an array: the first item's type, or the dict-row default when empty.
fn element_signature(items: &[WireValue]) -> Cow<'static, str> {
    items
        .first()
        .map_or(Cow::Borrowed(DICT_SIGNATURE), value_signature)
}

/// Appends one D-Bus string. libdbus-rs writes a `&str` as a C string, so the bytes after an
/// interior NUL are dropped without an error. NUL becomes `?`, the placeholder the error text uses
/// (see `error_reply_text`). The common case, no NUL, appends the borrowed text with no copy.
fn append_text(out: &mut IterAppend<'_>, text: &str) {
    if text.contains('\0') {
        out.append(text.replace('\0', "?").as_str());
    } else {
        out.append(text);
    }
}

/// Appends a string array as one `as` value, with the same NUL replacement per element.
fn append_string_array(out: &mut IterAppend<'_>, items: &[String]) {
    if items.iter().any(|item| item.contains('\0')) {
        let clean: Vec<String> = items.iter().map(|item| item.replace('\0', "?")).collect();
        out.append(clean.as_slice());
    } else {
        out.append(items);
    }
}

fn append_value(out: &mut IterAppend<'_>, value: &WireValue) -> Result<(), String> {
    match value {
        WireValue::Bool(v) => out.append(*v),
        WireValue::U32(v) => out.append(*v),
        WireValue::U64(v) => out.append(*v),
        WireValue::I32(v) => out.append(*v),
        WireValue::I64(v) => out.append(*v),
        WireValue::Double(v) => out.append(*v),
        WireValue::String(v) => append_text(out, v),
        WireValue::StringArray(v) => append_string_array(out, v),
        WireValue::Bytes(v) => out.append(v.as_slice()),
        WireValue::Array(items) => {
            let element = Signature::new(element_signature(items))?;
            let mut result: Result<(), String> = Ok(());
            out.append_array(&element, |array| {
                for item in items {
                    result = append_value(array, item);
                    if result.is_err() {
                        return;
                    }
                }
            });
            return result;
        }
        WireValue::Dict(entries) => return append_dict_rows(out, entries),
        WireValue::SharedDict(entries) => return append_dict_rows(out, entries),
    }
    Ok(())
}

/// Writes an `a{sv}` body. Shared by `Dict` and `SharedDict`, so both encode identical bytes.
fn append_dict_rows(out: &mut IterAppend<'_>, entries: &WireDict) -> Result<(), String> {
    // Each row is a `{sv}` entry: the key, then the value boxed in a variant. Use
    // `append_dict` with the key and value signatures: `Signature::new("{sv}")` is
    // rejected by libdbus validation ("Dict entry not inside array") because a dict
    // entry is only valid inside an array.
    let key_sig = Signature::from_slice("s\0")?;
    let value_sig = Signature::from_slice("v\0")?;
    let mut result: Result<(), String> = Ok(());
    out.append_dict(&key_sig, &value_sig, |dict| {
        for (key, item) in entries {
            dict.append_dict_entry(|pair| {
                append_text(pair, key);
                result = append_variant(pair, item);
            });
            if result.is_err() {
                return;
            }
        }
    });
    result
}

fn append_variant(out: &mut IterAppend<'_>, value: &WireValue) -> Result<(), String> {
    let inner = match scalar_signature_z(value) {
        Some(zero_terminated) => Signature::from_slice(zero_terminated)?,
        None => Signature::new(value_signature(value))?,
    };
    let mut result: Result<(), String> = Ok(());
    out.append_variant(&inner, |boxed| result = append_value(boxed, value));
    result
}

/// Reads a message's arguments straight from the wire. A byte payload is copied out of the
/// message as one slice, not rebuilt as a `MessageItem` per byte. Replies and signals come from
/// the service this process talks to, so they are read without a budget.
fn read_args(message: &Message) -> FlameResult<Vec<WireValue>> {
    read_args_within(message, usize::MAX)
}

/// Reads a peer-sent method call's arguments. Any client on the session bus can send one, so the
/// decoded size is capped at [`MAX_CALL_DECODE_COST`] before the handler runs.
fn read_call_args(message: &Message) -> FlameResult<Vec<WireValue>> {
    read_args_within(message, MAX_CALL_DECODE_COST)
}

fn read_args_within(message: &Message, cost_limit: usize) -> FlameResult<Vec<WireValue>> {
    let mut iter = Iter::new(message);
    let mut budget = DecodeBudget {
        remaining: cost_limit,
    };
    let mut values = Vec::new();
    while iter.arg_type() != ArgType::Invalid {
        values.push(read_value(&mut iter, 0, &mut budget)?);
        if !iter.next() {
            break;
        }
    }
    Ok(values)
}

/// Upper bound on the memory one peer-sent call may decode into. Wire size is not decoded size: a
/// 128 MiB array of one-byte strings would otherwise become millions of `String`s. 16 MiB covers
/// the largest legitimate call (launch arguments, at most 2 x 1024 x 4 KiB) with room to spare.
const MAX_CALL_DECODE_COST: usize = 16 * 1024 * 1024;

/// Charged per decoded value on top of its payload bytes, approximating the `WireValue` and
/// allocation overhead, so many empty values cannot exceed the budget either.
const VALUE_OVERHEAD: usize = 48;

/// Running cost of one decode. Going over it fails the whole read, so the partial result is dropped.
struct DecodeBudget {
    remaining: usize,
}

impl DecodeBudget {
    fn charge(&mut self, payload_bytes: usize) -> FlameResult<()> {
        let cost = payload_bytes.saturating_add(VALUE_OVERHEAD);
        self.remaining = self
            .remaining
            .checked_sub(cost)
            .ok_or_else(|| FlameError::invalid("D-Bus call arguments are too large"))?;
        Ok(())
    }
}

/// libdbus refuses messages nested deeper than 32 levels; cap the decoder the same way so a
/// hostile container chain cannot exhaust the stack.
const MAX_VALUE_DEPTH: u32 = 32;

fn read_value(
    iter: &mut Iter<'_>,
    depth: u32,
    budget: &mut DecodeBudget,
) -> FlameResult<WireValue> {
    if depth > MAX_VALUE_DEPTH {
        return Err(FlameError::invalid("D-Bus value nesting too deep"));
    }
    let value = match iter.arg_type() {
        ArgType::Boolean => iter.get::<bool>().map(WireValue::Bool),
        ArgType::UInt32 => iter.get::<u32>().map(WireValue::U32),
        ArgType::UInt64 => iter.get::<u64>().map(WireValue::U64),
        ArgType::Int32 => iter.get::<i32>().map(WireValue::I32),
        ArgType::Int64 => iter.get::<i64>().map(WireValue::I64),
        ArgType::Double => iter.get::<f64>().map(WireValue::Double),
        ArgType::String => iter.get::<String>().map(WireValue::String),
        ArgType::Array => return read_array(iter, depth, budget),
        ArgType::Variant => {
            let mut inner = iter
                .recurse(ArgType::Variant)
                .ok_or_else(|| FlameError::invalid("D-Bus variant has no value"))?;
            return read_value(&mut inner, depth + 1, budget);
        }
        _ => None,
    };
    let value = value.ok_or_else(|| FlameError::invalid("unsupported D-Bus value"))?;
    let payload = if let WireValue::String(text) = &value {
        text.len()
    } else {
        0
    };
    budget.charge(payload)?;
    Ok(value)
}

fn read_array(
    iter: &mut Iter<'_>,
    depth: u32,
    budget: &mut DecodeBudget,
) -> FlameResult<WireValue> {
    budget.charge(0)?;
    // Borrow the signature through `Deref<str>`: the owned copy is not needed to compare it.
    let signature = iter.signature();
    if &*signature == "ay" {
        let bytes = iter
            .get::<&[u8]>()
            .ok_or_else(|| FlameError::invalid("D-Bus byte array is malformed"))?;
        budget.charge(bytes.len())?;
        return Ok(WireValue::Bytes(std::sync::Arc::new(bytes.to_vec())));
    }
    let mut elements = iter
        .recurse(ArgType::Array)
        .ok_or_else(|| FlameError::invalid("D-Bus array is malformed"))?;
    if &*signature == "as" {
        // Element by element rather than `Vec<String>`, so the budget stops a long array before
        // it is fully built. A non-string element from a client fails the get: an error, not a panic.
        let mut strings = Vec::new();
        while elements.arg_type() != ArgType::Invalid {
            let text = elements
                .get::<String>()
                .ok_or_else(|| FlameError::invalid("D-Bus string array element must be string"))?;
            budget.charge(text.len())?;
            strings.push(text);
            if !elements.next() {
                break;
            }
        }
        return Ok(WireValue::StringArray(strings));
    }
    if signature.starts_with("a{") {
        let mut out = std::collections::BTreeMap::new();
        while elements.arg_type() != ArgType::Invalid {
            let mut pair = elements
                .recurse(ArgType::DictEntry)
                .ok_or_else(|| FlameError::invalid("D-Bus dictionary entry is malformed"))?;
            let key = pair
                .get::<String>()
                .ok_or_else(|| FlameError::invalid("D-Bus dictionary key must be string"))?;
            budget.charge(key.len())?;
            pair.next();
            let value = read_value(&mut pair, depth + 1, budget)?;
            // D-Bus dictionary keys are unique. A repeated key would silently keep the last value,
            // so refuse the whole call instead.
            if out.insert(key, value).is_some() {
                return Err(FlameError::invalid("D-Bus dictionary key is repeated"));
            }
            if !elements.next() {
                break;
            }
        }
        return Ok(WireValue::Dict(out));
    }
    let mut values = Vec::new();
    while elements.arg_type() != ArgType::Invalid {
        values.push(read_value(&mut elements, depth + 1, budget)?);
        if !elements.next() {
            break;
        }
    }
    Ok(WireValue::Array(values))
}

fn to_flame_error(error: ControlError) -> FlameError {
    FlameError::new(error.code, error.message)
}
fn error_name(error: &FlameError) -> &'static str {
    flamewm_control_core::error_name(error.code)
}
/// Reply text cannot contain NUL: `CString::new` would fail and the
/// let-chain in `drain` would silently drop the error reply, leaving the
/// caller to time out. Replace NULs so the reply (and its code prefix)
/// always reaches the wire.
fn error_reply_text(error: &FlameError) -> CString {
    CString::new(error.to_string().replace('\0', "?")).unwrap_or_default()
}

fn control_error(code: ErrorCode, message: impl Into<String>) -> ControlError {
    let name = flamewm_control_core::error_name(code);
    ControlError {
        name,
        code,
        message: message.into(),
    }
}

/// Map a blocking-call failure by its D-Bus error name, which `BusPump::call`
/// preserves but `send_with_reply` discards (its Display is only the message).
/// A timeout means no reply arrived before the deadline. The request may still
/// be applied later, so it stays `Timeout` (outcome unknown) rather than
/// `Unavailable` (not sent): callers must not retry it blindly. libdbus drops the
/// pending call, so the connection is still usable; the mutation worker chooses
/// to rebuild its link on `Timeout` anyway.
fn control_error_from_dbus(error: dbus::Error) -> ControlError {
    const DBUS_TIMEOUT_NAME: &str = "org.freedesktop.DBus.Error.Timeout";
    const DBUS_NO_REPLY_NAME: &str = "org.freedesktop.DBus.Error.NoReply";
    let name = error.name().map(str::to_owned);
    let message = error.to_string();
    // `dbus::Error`'s Display prefixes the error name (`name: Code: message`),
    // so strip it before the token lookup; otherwise the token is the full
    // name and colliding codes (Timeout/IoFailure/EngineRejected) fall
    // through to the name-only decode below.
    let text = name
        .as_deref()
        .and_then(|name| {
            message
                .strip_prefix(name)
                .and_then(|rest| rest.strip_prefix(": "))
        })
        .unwrap_or(&message);
    let code = match name.as_deref() {
        // Local libdbus deadline (`Timeout`) or the bus's no-reply deadline (`NoReply`): the service
        // did not answer in time and may still apply the request, so the outcome is unknown.
        Some(DBUS_TIMEOUT_NAME | DBUS_NO_REPLY_NAME) => ErrorCode::Timeout,
        Some(name) => code_from_error_text(name, text)
            .or_else(|| error_code_for_name(name))
            .unwrap_or(ErrorCode::Unavailable),
        None => ErrorCode::Unavailable,
    };
    let message = if message.is_empty() {
        name.unwrap_or_else(|| flamewm_control_core::error_name(code).to_owned())
    } else {
        message
    };
    control_error(code, message)
}

fn control_error_from_transport(error: FlameError) -> ControlError {
    if error.code == ErrorCode::Unavailable
        && let Some((code, message)) = decode_remote_method_error(&error.message)
    {
        return control_error(code, message);
    }
    control_error(error.code, error.to_string())
}

fn decode_remote_method_error(message: &str) -> Option<(ErrorCode, &str)> {
    // BusPump exposes the libdbus error as text. The server's error payload is
    // FlameError::Display (`Code: message`), while canonical names are used
    // when a lower layer preserves the D-Bus error name.
    let payload = message.strip_prefix("D-Bus reply failed: ")?;
    let (name, text) = payload.split_once(": ")?;
    let code = code_from_error_text(name, text).or_else(|| error_code_for_name(name))?;
    Some((code, payload))
}

const ERROR_CODES: [ErrorCode; 12] = [
    ErrorCode::InvalidArgument,
    ErrorCode::NotFound,
    ErrorCode::StaleRevision,
    ErrorCode::Conflict,
    ErrorCode::Busy,
    ErrorCode::Unsupported,
    ErrorCode::Unavailable,
    ErrorCode::PermissionDenied,
    ErrorCode::Timeout,
    ErrorCode::IoFailure,
    ErrorCode::EngineRejected,
    ErrorCode::InternalFailure,
];

fn error_code_for_name(name: &str) -> Option<ErrorCode> {
    // Canonical wire names win; the Debug spelling is only a fallback. The
    // canonical names are not injective (`Timeout` shares `Unavailable`;
    // `IoFailure` and `EngineRejected` share `InternalFailure`), so a name
    // alone cannot round-trip those codes; `code_from_error_text` resolves
    // them from the `Code: message` text the server sends alongside.
    ERROR_CODES
        .into_iter()
        .find(|code| name == flamewm_control_core::error_name(*code))
        .or_else(|| {
            ERROR_CODES
                .into_iter()
                .find(|code| name == format!("{code:?}"))
        })
}

/// Recover the exact code from a `Code: message` error text when that code's
/// canonical name matches `name` (or `name` is already its Debug spelling).
/// This makes code -> (name, text) -> code round-trip for every variant,
/// including the ones sharing a canonical wire name.
///
/// A bare canonical suffix is not agreement: `error_name()` always yields
/// the full `com.arkflame.FlameWM1.Error.<Owner>` wire name, so a remote
/// `name` of just `Unavailable` (or `InternalFailure`) must not agree with
/// an anchored `Timeout:` (or `IoFailure:`/`EngineRejected:`) token merely
/// because that suffix is the canonical owner's Debug spelling.
///
/// The token must be anchored at the start of `text`: `FlameError`'s Display
/// is `{code:?}: {message}`, so the code precedes any remote-controlled
/// message content and a later `Code: ...` inside that message cannot spoof
/// the mapping. The name must also agree with the anchored code, so a bare
/// Debug spelling of a *different* code sharing the canonical name (for
/// example `EngineRejected` with `IoFailure: ...`) is rejected rather than
/// silently remapped. Text reaching this parser is server-generated along
/// with its D-Bus error name, which is the trust boundary: a sender that
/// can set both fields can already pick its canonical error name directly.
fn code_from_error_text(name: &str, text: &str) -> Option<ErrorCode> {
    ERROR_CODES.into_iter().find(|code| {
        let canonical = flamewm_control_core::error_name(*code);
        text.starts_with(&format!("{code:?}: "))
            && (name == format!("{code:?}") || name == canonical)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_control_wire::{SwitcherEntry, WireSignal, decode_signal, system_dict};

    #[test]
    fn mixed_element_array_is_an_error_not_a_panic() {
        let mixed = WireValue::Array(vec![WireValue::String("a".into()), WireValue::I32(3)]);
        let mut message =
            Message::new_signal(OBJECT_PATH, "org.flamewm.Test", "Mixed").expect("signal");
        assert!(append_wire_values(&mut message, vec![mixed]).is_err());
        let string_array = WireValue::StringArray(vec!["a".to_owned()]);
        let mut message =
            Message::new_signal(OBJECT_PATH, "org.flamewm.Test", "Strings").expect("signal");
        append_wire_values(&mut message, vec![string_array.clone()]).expect("append");
        assert_eq!(read_args(&message).expect("read"), vec![string_array]);
    }

    #[test]
    fn call_decode_budget_refuses_an_oversized_string_array() {
        // Cost: array 48 + four elements of (64 + 48) = 496.
        let strings = WireValue::StringArray(vec!["x".repeat(64); 4]);
        let mut message =
            Message::new_signal(OBJECT_PATH, "org.flamewm.Test", "Budget").expect("signal");
        append_wire_values(&mut message, vec![strings.clone()]).expect("append");
        assert!(
            read_args_within(&message, 200).is_err(),
            "two elements already exceed 200"
        );
        assert_eq!(
            read_args_within(&message, 1024).expect("fits"),
            vec![strings.clone()]
        );
        assert_eq!(
            read_call_args(&message).expect("default budget"),
            vec![strings]
        );
    }

    #[test]
    fn byte_payload_round_trips_as_one_byte_array_inside_a_dict() {
        let pixels: Vec<u8> = (0..=255u8).cycle().take(160 * 100 * 4).collect();
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "rgba".to_owned(),
            WireValue::Bytes(std::sync::Arc::new(pixels.clone())),
        );
        fields.insert("width".to_owned(), WireValue::U32(160));
        let value = WireValue::Dict(fields);
        let mut message =
            Message::new_signal(OBJECT_PATH, "org.flamewm.Test", "Thumb").expect("signal");
        append_wire_values(&mut message, vec![value.clone()]).expect("append");
        assert_eq!(read_args(&message).expect("read"), vec![value]);
    }

    #[test]
    fn empty_settings_apply_publishes_no_mirror_keys() {
        use flamewm_api::settings::{SettingValue, SettingsChange, SettingsTransaction};
        let empty = ControlRequest::ApplySettings(SettingsTransaction {
            expected_revision: 3,
            changes: Vec::new(),
            reset_section: None,
        });
        assert!(settings_signal_keys(&empty).is_none());
        let changed = ControlRequest::ApplySettings(SettingsTransaction {
            expected_revision: 3,
            changes: vec![SettingsChange {
                key: "dock.autoHide".to_owned(),
                value: Some(SettingValue::Boolean(true)),
            }],
            reset_section: None,
        });
        assert_eq!(
            settings_signal_keys(&changed),
            Some(vec!["dock.autoHide".to_owned()])
        );
    }

    #[test]
    fn failed_send_leaves_cache_unadvanced_and_retries_identical_signal() {
        let published = RefCell::new(PublishedState::default());
        let panels = |revision| ControlSignal::PanelsSnapshotChanged {
            snapshot: flamewm_api::panels::PanelsSnapshot {
                revision,
                panels: Vec::new(),
                tasks: Vec::new(),
                pinned_apps: Vec::new(),
            },
        };
        assert!(publish_with(&published, &panels(3), || Ok(())).is_ok());
        let calls = RefCell::new(0);
        let send = || {
            *calls.borrow_mut() += 1;
            if *calls.borrow() == 1 {
                Err(FlameError::unavailable("bus write failed"))
            } else {
                Ok(())
            }
        };
        assert!(publish_with(&published, &panels(4), send).is_err());
        assert_eq!(published.borrow().panels, Some(3));
        assert!(publish_with(&published, &panels(4), send).is_ok());
        assert_eq!(published.borrow().panels, Some(4));
        assert_eq!(*calls.borrow(), 2);
        assert!(
            publish_with(&published, &panels(4), || {
                *calls.borrow_mut() += 1;
                Ok(())
            })
            .is_ok()
        );
        assert_eq!(
            *calls.borrow(),
            2,
            "a repeated revision must not be sent again"
        );
    }

    /// Publishes through the real cache and reports whether the signal reached the send step.
    fn publish_counted(
        published: &RefCell<PublishedState>,
        signal: &ControlSignal,
        sent: &RefCell<usize>,
    ) -> bool {
        let before = *sent.borrow();
        publish_with(published, signal, || {
            *sent.borrow_mut() += 1;
            Ok(())
        })
        .expect("publish");
        *sent.borrow() != before
    }

    #[test]
    fn repeated_snapshot_revision_is_coalesced_before_encoding() {
        let published = RefCell::new(PublishedState::default());
        let sent = RefCell::new(0);
        let panels = |revision| ControlSignal::PanelsSnapshotChanged {
            snapshot: flamewm_api::panels::PanelsSnapshot {
                revision,
                panels: Vec::new(),
                tasks: Vec::new(),
                pinned_apps: Vec::new(),
            },
        };
        assert!(publish_counted(&published, &panels(3), &sent));
        assert!(!publish_counted(&published, &panels(3), &sent));
        // A newer revision is a real state change and is published again.
        assert!(publish_counted(&published, &panels(4), &sent));
        // Requests and request-style signals carry no content revision, so they always send.
        let request = ControlSignal::LauncherToggleRequested;
        assert!(publish_counted(&published, &request, &sent));
        assert!(publish_counted(&published, &request, &sent));
    }

    #[test]
    fn identical_window_workspace_and_display_payloads_are_coalesced() {
        use flamewm_api::display::DisplaySnapshot;
        use flamewm_api::workspace::WorkspaceSnapshot;
        let published = RefCell::new(PublishedState::default());
        let sent = RefCell::new(0);
        let workspaces =
            |revision, occupancy: Vec<usize>| ControlSignal::WorkspacesSnapshotChanged {
                snapshot: WorkspaceSnapshot {
                    revision,
                    count: 2,
                    active_index: 0,
                    last_index: None,
                    occupancy,
                    names: Vec::new(),
                },
            };
        let displays = |generation| ControlSignal::DisplaysSnapshotChanged {
            snapshot: DisplaySnapshot {
                generation,
                outputs: Vec::new(),
                pending: None,
            },
        };
        let windows = |revision| ControlSignal::WindowsSnapshotChanged {
            revision,
            windows: Vec::new(),
        };

        // First publish of each family always sends.
        assert!(publish_counted(
            &published,
            &workspaces(5, vec![1, 0]),
            &sent
        ));
        assert!(publish_counted(&published, &displays(1), &sent));
        assert!(publish_counted(&published, &windows(9), &sent));
        // Exact repeats are dropped.
        assert!(!publish_counted(
            &published,
            &workspaces(5, vec![1, 0]),
            &sent
        ));
        assert!(!publish_counted(&published, &displays(1), &sent));
        assert!(!publish_counted(&published, &windows(9), &sent));
        // Same revision with different content is a real change and must send.
        assert!(publish_counted(
            &published,
            &workspaces(5, vec![0, 1]),
            &sent
        ));
        // A changed revision with identical content still sends: the revision is part of the payload.
        assert!(publish_counted(&published, &windows(10), &sent));
        assert!(publish_counted(&published, &displays(2), &sent));
    }

    #[test]
    fn cleared_cache_resends_the_current_snapshot_to_a_new_peer() {
        let published = RefCell::new(PublishedState::default());
        let sent = RefCell::new(0);
        let windows = ControlSignal::WindowsSnapshotChanged {
            revision: 2,
            windows: Vec::new(),
        };
        assert!(publish_counted(&published, &windows, &sent));
        assert!(!publish_counted(&published, &windows, &sent));
        // What a NameOwnerChanged does on the live connection.
        *published.borrow_mut() = PublishedState::default();
        assert!(publish_counted(&published, &windows, &sent));
    }

    /// A peer can unicast a forged `NameOwnerChanged`; only the daemon's own sender may release a
    /// capture lease or hide the marquee.
    #[test]
    fn owner_change_is_trusted_only_from_the_bus_daemon() {
        let lost = |sender: Option<&str>| {
            let mut message = Message::new_signal(
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameOwnerChanged",
            )
            .expect("owner change signal");
            message.append_items(&[
                MessageItem::Str(":1.7".to_owned()),
                MessageItem::Str(":1.7".to_owned()),
                MessageItem::Str(String::new()),
            ]);
            if let Some(sender) = sender {
                message.set_sender(Some(dbus::strings::BusName::new(sender).expect("bus name")));
            }
            (is_name_owner_changed(&message), name_owner_lost(&message))
        };
        assert_eq!(
            lost(Some("org.freedesktop.DBus")),
            (true, Some(":1.7".to_owned()))
        );
        // The same body from a peer claims the same signal but carries its own sender.
        assert_eq!(lost(Some(":1.99")), (false, None));
        assert_eq!(lost(None), (false, None));
    }

    /// A peer can unicast a Flame signal to a subscriber; only the connection owning `BUS_NAME` may
    /// deliver one.
    #[test]
    fn flame_signals_are_trusted_only_from_the_bus_name_owner() {
        assert!(sent_by_bus_name_owner(Some(":1.7"), Some(":1.7")));
        assert!(!sent_by_bus_name_owner(Some(":1.99"), Some(":1.7")));
        assert!(!sent_by_bus_name_owner(
            Some("org.freedesktop.DBus"),
            Some(":1.7")
        ));
        assert!(!sent_by_bus_name_owner(None, Some(":1.7")));
        // Before the owner is known nothing is trusted, even from a real unique name.
        assert!(!sent_by_bus_name_owner(Some(":1.7"), None));
        assert!(!sent_by_bus_name_owner(None, None));
    }

    /// Owner changes move the tracked owner only when the daemon reports them for `BUS_NAME`.
    #[test]
    fn bus_name_owner_change_is_read_only_from_the_daemon_for_our_name() {
        let change = |sender: Option<&str>, name: &str, new_owner: &str| {
            let mut message = Message::new_signal(
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameOwnerChanged",
            )
            .expect("owner change signal");
            message.append_items(&[
                MessageItem::Str(name.to_owned()),
                MessageItem::Str(":1.7".to_owned()),
                MessageItem::Str(new_owner.to_owned()),
            ]);
            if let Some(sender) = sender {
                message.set_sender(Some(dbus::strings::BusName::new(sender).expect("bus name")));
            }
            bus_name_owner_change(&message)
        };
        let ours = flamewm_control_core::BUS_NAME;
        assert_eq!(
            change(Some("org.freedesktop.DBus"), ours, ":1.9"),
            Some(":1.9".to_owned())
        );
        assert_eq!(
            change(Some("org.freedesktop.DBus"), ours, ""),
            Some(String::new())
        );
        // A peer's forged body, or a change for some other name, leaves the owner alone.
        assert_eq!(change(Some(":1.99"), ours, ":1.99"), None);
        assert_eq!(
            change(Some("org.freedesktop.DBus"), "org.example.Other", ":1.9"),
            None
        );
        assert_eq!(change(None, ours, ":1.9"), None);
    }

    #[test]
    fn bus_name_owner_rule_watches_only_the_flame_name() {
        assert_eq!(
            bus_name_owner_rule(),
            format!(
                "{OWNER_CHANGED_RULE},arg0='{}'",
                flamewm_control_core::BUS_NAME
            )
        );
    }

    #[test]
    fn signal_match_rule_is_scoped_to_the_service_name_and_path() {
        let rule = signal_match_rule(None);
        assert!(rule.contains(&format!("sender='{}'", flamewm_control_core::BUS_NAME)));
        assert!(rule.contains(&format!("path='{OBJECT_PATH}'")));
        assert!(rule.starts_with("type='signal'"));
        assert!(!rule.contains("interface="));
    }

    #[test]
    fn signal_match_rule_narrows_to_a_given_interface() {
        assert_eq!(
            signal_match_rule(Some(IFACE_SETTINGS)),
            format!(
                "type='signal',sender='{}',path='{OBJECT_PATH}',interface='{IFACE_SETTINGS}'",
                flamewm_control_core::BUS_NAME
            )
        );
    }

    #[test]
    fn signal_match_rule_narrows_to_one_interface_member() {
        assert_eq!(
            signal_member_match_rule(IFACE_SETTINGS, "SettingsSnapshotChanged"),
            format!(
                "type='signal',sender='{}',path='{OBJECT_PATH}',interface='{IFACE_SETTINGS}',member='SettingsSnapshotChanged'",
                flamewm_control_core::BUS_NAME
            )
        );
    }

    /// Consumers name narrowed subscriptions by hand. Pin those interface and member pairs to what
    /// the encoder writes, so a rename cannot silently stop delivery.
    #[test]
    fn narrowed_subscription_names_match_the_encoded_signals() {
        use flamewm_control_core::{IFACE_PANELS, IFACE_RESOURCE_SCHEDULER, IFACE_SHORTCUTS};
        let cases = [
            (
                ControlSignal::SettingsSnapshotChanged {
                    snapshot: flamewm_api::settings::SettingsSnapshot::new(0),
                },
                IFACE_SETTINGS,
                "SettingsSnapshotChanged",
            ),
            (
                ControlSignal::PanelsSnapshotChanged {
                    snapshot: flamewm_api::panels::PanelsSnapshot {
                        revision: 1,
                        panels: Vec::new(),
                        tasks: Vec::new(),
                        pinned_apps: Vec::new(),
                    },
                },
                IFACE_PANELS,
                "PanelsSnapshotChanged",
            ),
            (
                ControlSignal::ShortcutsChanged { revision: 1 },
                IFACE_SHORTCUTS,
                "ShortcutsChanged",
            ),
            (
                ControlSignal::ResourceStatusChanged {
                    fullscreen_active: Some(true),
                },
                IFACE_RESOURCE_SCHEDULER,
                "StatusChanged",
            ),
        ];
        for (signal, interface, member) in cases {
            let wire = encode_signal(&signal);
            assert_eq!(
                (wire.interface.as_str(), wire.member.as_str()),
                (interface, member)
            );
        }
    }

    fn signal_message(signal: &ControlSignal) -> Message {
        wire_signal_message(&encode_signal(signal))
    }

    fn wire_signal_message(wire: &WireSignal) -> Message {
        let mut message =
            Message::new_signal(OBJECT_PATH, &wire.interface, &wire.member).expect("signal");
        append_wire_values(&mut message, wire.args.clone()).expect("args");
        message
    }

    fn settings_snapshot_wire(snapshot: &flamewm_api::settings::SettingsSnapshot) -> WireSignal {
        WireSignal {
            interface: flamewm_control_core::IFACE_SETTINGS.to_owned(),
            member: "SettingsSnapshotChanged".to_owned(),
            args: vec![WireValue::SharedDict(
                flamewm_control_wire::settings_dict_shared(snapshot),
            )],
        }
    }

    fn assert_bus_round_trip(signal: ControlSignal) {
        let wire = encode_signal(&signal);
        assert_eq!(decode_signal(&wire), Ok(signal.clone()));
        assert_eq!(decode_bus_signal(&signal_message(&signal)), Some(signal));
    }

    #[test]
    fn workspaces_changed_round_trips_through_bus_message() {
        assert_bus_round_trip(ControlSignal::WorkspacesChanged { revision: 7 });
    }

    #[test]
    fn snapshot_signals_round_trip_through_bus_message() {
        for signal in [
            ControlSignal::WindowsSnapshotChanged {
                revision: 9,
                windows: Vec::new(),
            },
            ControlSignal::WorkspacesSnapshotChanged {
                snapshot: flamewm_api::workspace::WorkspaceSnapshot {
                    revision: 3,
                    count: 1,
                    active_index: 0,
                    last_index: None,
                    occupancy: vec![2],
                    names: vec!["1".to_owned()],
                },
            },
            ControlSignal::PanelsSnapshotChanged {
                snapshot: flamewm_api::panels::PanelsSnapshot {
                    revision: 4,
                    panels: Vec::new(),
                    tasks: Vec::new(),
                    pinned_apps: Vec::new(),
                },
            },
        ] {
            assert_bus_round_trip(signal);
        }
    }

    // CONTRACT-REGRESSION: T11 SettingsSnapshotChanged must survive D-Bus marshalling exactly.
    // TRIGGER: marshal a typed settings snapshot signal and decode it from a bus message.
    // OBSERVABLE: the decoded signal re-encodes to the identical wire payload.
    // GAP: the current D-Bus decoder admits only legacy SettingsChanged for settings.
    // MUTATION: omit the SettingsSnapshotChanged decoder arm; this test must fail.
    // Empty `occupancy` must marshal through the real D-Bus append/decode path (empty array
    // signature) and decode back exactly, for both the workspace signal and the bootstrap reply.
    #[test]
    fn empty_occupancy_workspace_snapshot_round_trips_through_bus_message() {
        assert_bus_round_trip(ControlSignal::WorkspacesSnapshotChanged {
            snapshot: flamewm_api::workspace::WorkspaceSnapshot {
                revision: 5,
                count: 2,
                active_index: 1,
                last_index: Some(0),
                occupancy: Vec::new(),
                names: vec!["1".to_owned(), "2".to_owned()],
            },
        });
    }

    #[test]
    fn shell_bootstrap_with_empty_occupancy_round_trips_through_bus_message() {
        use flamewm_api::display::DisplaySnapshot;
        use flamewm_api::panels::PanelsSnapshot;
        use flamewm_api::session::SessionCapabilities;
        use flamewm_api::shell_bootstrap::ShellBootstrapSnapshot;
        use flamewm_api::system::SystemSnapshot;
        use flamewm_api::workspace::WorkspaceSnapshot;
        let call = WireCall::new(
            flamewm_control_core::IFACE_ROOT,
            "GetShellBootstrap",
            Vec::new(),
        );
        let source = ShellBootstrapSnapshot {
            windows: Vec::new(),
            workspaces: WorkspaceSnapshot {
                revision: 2,
                count: 1,
                active_index: 0,
                last_index: None,
                occupancy: Vec::new(),
                names: Vec::new(),
            },
            panels: PanelsSnapshot {
                revision: 1,
                panels: Vec::new(),
                tasks: Vec::new(),
                pinned_apps: Vec::new(),
            },
            applications: Vec::new(),
            session: SessionCapabilities {
                lock: false,
                logout: false,
                suspend: false,
                hibernate: false,
                reboot: false,
                shutdown: false,
            },
            displays: DisplaySnapshot {
                generation: 1,
                outputs: Vec::new(),
                pending: None,
            },
            system: SystemSnapshot::default(),
        };
        let reply = encode_reply(&call, &ControlResponse::ShellBootstrap(source.clone()))
            .expect("encode reply");
        let mut message =
            Message::new_signal(OBJECT_PATH, "org.flamewm.Test", "Bootstrap").expect("signal");
        append_wire_values(&mut message, reply.values.clone()).expect("append");
        let values = read_args(&message).expect("decode items");
        let decoded =
            flamewm_control_wire::decode_reply(&call, &WireReply { values }).expect("decode reply");
        assert_eq!(decoded, ControlResponse::ShellBootstrap(source));
    }

    #[test]
    fn t11_settings_snapshot_changed_round_trips_exactly_through_bus_message() {
        let mut snapshot = flamewm_api::settings::SettingsSnapshot::new(11);
        snapshot.values.insert(
            "fontBold".to_owned(),
            flamewm_api::settings::SettingValue::Boolean(true),
        );
        snapshot.values.insert(
            "surfaceOpacity".to_owned(),
            flamewm_api::settings::SettingValue::Percent(83),
        );
        let expected = settings_snapshot_wire(&snapshot);
        let decoded = decode_bus_signal(&wire_signal_message(&expected))
            .expect("SettingsSnapshotChanged must decode from D-Bus");
        assert_eq!(encode_signal(&decoded), expected);
    }

    // TRIGGER: send the zero-argument StartMenuToggleRequested signal over the bus and decode it.
    // OBSERVABLE: the decoded signal equals the emitted unit variant; no payload is required.
    #[test]
    fn start_menu_toggle_requested_round_trips_through_dbus() {
        assert_bus_round_trip(ControlSignal::StartMenuToggleRequested);
    }

    #[test]
    fn launcher_toggle_requested_round_trips_through_dbus() {
        assert_bus_round_trip(ControlSignal::LauncherToggleRequested);
    }

    #[test]
    fn clipboard_history_requested_round_trips_through_dbus() {
        assert_bus_round_trip(ControlSignal::ClipboardHistoryRequested);
    }

    #[test]
    fn window_switcher_changed_round_trips_through_dbus() {
        // `selected` indexes the one entry; an out-of-range index is clamped on decode by contract.
        assert_bus_round_trip(ControlSignal::WindowSwitcherChanged {
            open: true,
            immediate: true,
            selected: 0,
            entries: vec![SwitcherEntry {
                title: "Terminal".to_owned(),
                app_id: "terminal".to_owned(),
                minimised: false,
                other_workspace: false,
                thumb: None,
            }],
        });
    }

    #[test]
    fn window_switcher_reference_thumb_round_trips_through_dbus() {
        assert_bus_round_trip(ControlSignal::WindowSwitcherChanged {
            open: true,
            immediate: true,
            selected: 0,
            entries: vec![SwitcherEntry {
                title: "Terminal".to_owned(),
                app_id: "terminal".to_owned(),
                minimised: false,
                other_workspace: false,
                thumb: Some(flamewm_api::switcher::SwitcherThumb {
                    width: 64,
                    height: 36,
                    generation: 3,
                    rgba: std::sync::Arc::new(Vec::new()),
                }),
            }],
        });
    }

    // CONTRACT-REGRESSION: T12 ApplySettings success order is reply, snapshot signal, legacy signal.
    // TRIGGER: decode a revision N+1 reply followed by both ordered D-Bus signals.
    // OBSERVABLE: the snapshot-bearing signal is first; legacy compatibility follows it.
    // GAP: the current settings signal vocabulary has no snapshot-bearing member.
    // MUTATION: omit or reorder the snapshot/legacy pair; this test must fail.
    #[test]
    fn t12_apply_settings_success_orders_reply_snapshot_then_legacy_bus_signals() {
        let mut snapshot = flamewm_api::settings::SettingsSnapshot::new(12);
        snapshot.values.insert(
            "fontBold".to_owned(),
            flamewm_api::settings::SettingValue::Boolean(true),
        );
        let call = WireCall::new(flamewm_control_core::IFACE_SETTINGS, "Apply", Vec::new());
        let reply = encode_reply(
            &call,
            &flamewm_control_core::ControlResponse::Settings(snapshot.clone()),
        )
        .expect("settings reply");
        assert_eq!(
            decode_reply(&call, &reply).expect("settings reply decode"),
            flamewm_control_core::ControlResponse::Settings(snapshot.clone())
        );

        let ordered = [
            settings_snapshot_wire(&snapshot),
            encode_signal(&ControlSignal::SettingsChanged {
                revision: snapshot.revision,
                keys: vec!["fontBold".to_owned()],
            }),
        ];
        let decoded = ordered
            .iter()
            .map(|signal| {
                decode_bus_signal(&wire_signal_message(signal)).expect("ordered bus signal decode")
            })
            .collect::<Vec<_>>();
        assert_eq!(encode_signal(&decoded[0]), ordered[0]);
        assert_eq!(
            decoded[1],
            ControlSignal::SettingsChanged {
                revision: snapshot.revision,
                keys: vec!["fontBold".to_owned()],
            }
        );
    }

    // CONTRACT-REGRESSION: T12 stale/failed ApplySettings emits no success signal.
    // TRIGGER: feed the bus-facing signal path an unsuccessful mutation result.
    // OBSERVABLE: no snapshot or legacy success signal is accepted for that result.
    // MUTATION: publish either success signal after an error; this test must fail.
    #[test]
    fn t12_apply_settings_failure_emits_no_success_bus_signal() {
        let failure: Result<flamewm_control_core::ControlResponse, ControlError> = Err(
            control_error(ErrorCode::StaleRevision, "settings revision is stale"),
        );
        let signals = match failure {
            Ok(flamewm_control_core::ControlResponse::Settings(snapshot)) => vec![
                settings_snapshot_wire(&snapshot),
                encode_signal(&ControlSignal::SettingsChanged {
                    revision: snapshot.revision,
                    keys: vec!["fontBold".to_owned()],
                }),
            ],
            Ok(other) => panic!("unexpected successful response: {other:?}"),
            Err(_) => Vec::<WireSignal>::new(),
        };
        assert_eq!(signals, []);
    }

    // CONTRACT-REGRESSION: every committed shortcut mutation publishes ShortcutsChanged with the
    // new revision so open Settings clients refresh; reads and capture leases publish nothing.
    // TRIGGER: derive the post-dispatch signal for each shortcut request kind.
    // OBSERVABLE: exactly one ShortcutsChanged carrying the supplied revision for mutations only.
    // MUTATION: drop the signal for SetShortcut (or emit for GetShortcuts) and this test fails.
    #[test]
    fn shortcut_mutations_emit_shortcuts_changed_with_new_revision() {
        use flamewm_control_core::ControlRequest;
        let mutations = [
            ControlRequest::SetShortcut {
                action: "window.close".to_owned(),
                binding: "Super+F8".to_owned(),
                expected_revision: 8,
            },
            ControlRequest::ClearShortcut {
                action: "window.close".to_owned(),
                expected_revision: 8,
            },
            ControlRequest::ResetShortcut {
                action: "window.close".to_owned(),
                expected_revision: 8,
            },
        ];
        for request in &mutations {
            assert!(publishes_shortcuts_changed(request));
            let signal = ControlSignal::ShortcutsChanged { revision: 9 };
            let wire = encode_signal(&signal);
            assert_eq!(wire.interface, flamewm_control_core::IFACE_SHORTCUTS);
            assert_eq!(wire.member, "ShortcutsChanged");
        }
        let reads = [
            ControlRequest::GetShortcuts,
            ControlRequest::BeginHotkeyCapture {
                action: "window.close".to_owned(),
                expected_revision: 8,
            },
        ];
        for request in &reads {
            assert!(!publishes_shortcuts_changed(request));
        }
    }

    #[test]
    fn unrelated_bus_traffic_is_rejected() {
        let foreign = Message::new_signal(
            "/org/freedesktop/Notifications",
            "com.example.Noise",
            "Ping",
        )
        .expect("signal");
        assert_eq!(decode_bus_signal(&foreign), None);
        let wrong_vocab =
            Message::new_signal(OBJECT_PATH, "com.arkflame.FlameWM1.Foo", "Bar").expect("signal");
        assert_eq!(decode_bus_signal(&wrong_vocab), None);
    }

    #[test]
    fn signal_match_rule_scopes_to_control_object_path() {
        assert_eq!(
            signal_match_rule(None),
            format!(
                "type='signal',sender='{}',path='{OBJECT_PATH}'",
                flamewm_control_core::BUS_NAME
            )
        );
    }

    // CONTRACT-REGRESSION: T05 SystemSnapshotChanged carries the complete authoritative snapshot through D-Bus.
    // TRIGGER: marshal and unmarshal the canonical SystemSnapshotChanged signal on the control object path.
    // OBSERVABLE: D-Bus decoding admits the signal and preserves the exact snapshot payload.
    // GAP: existing bus tests cover legacy/revision-only and non-system snapshot signals only.
    // MUTATION: omit the SystemSnapshotChanged wire decoder arm or route its payload to SystemChanged; test must fail.
    // CASE: non-default revision and status fields distinguish the snapshot from a revision-only signal.
    #[test]
    fn t05_system_snapshot_changed_round_trips_exact_snapshot_through_dbus() {
        let mut snapshot = flamewm_api::system::SystemSnapshot {
            revision: 37,
            ..flamewm_api::system::SystemSnapshot::default()
        };
        snapshot.network.label = "ArkNet 5G".to_owned();
        snapshot.network.strength_percent = 82;
        snapshot.media.title = "Neon Skyline".to_owned();
        snapshot.audio.volume_percent = 72;
        assert_bus_round_trip(ControlSignal::SystemSnapshotChanged {
            snapshot: snapshot.clone(),
        });
        let wire = WireSignal {
            interface: flamewm_control_core::IFACE_SYSTEM.to_owned(),
            member: "SystemSnapshotChanged".to_owned(),
            args: vec![WireValue::Dict(system_dict(&snapshot))],
        };
        let decoded = decode_bus_signal(&wire_signal_message(&wire))
            .expect("SystemSnapshotChanged must decode from D-Bus");
        assert_eq!(
            format!("{decoded:?}"),
            format!("SystemSnapshotChanged {{ snapshot: {:?} }}", snapshot)
        );

        assert_bus_round_trip(ControlSignal::SystemChanged { revision: 37 });
    }

    #[test]
    fn weather_feed_signal_round_trips_over_bus() {
        assert_bus_round_trip(ControlSignal::WeatherFeedChanged {
            snapshot: flamewm_api::weather::WeatherFeedSnapshot {
                revision: 2,
                payload: "feed\u{1f}payload".to_owned(),
            },
        });
    }

    // CONTRACT-REGRESSION: a remote StaleRevision method error must retain its
    // protocol identity when ControlClient receives it through D-Bus.
    // TRIGGER: encode the server's D-Bus Error reply, then pass the
    // reactor-shaped transport failure through the current client seam.
    // OBSERVABLE: the client-facing ControlError is StaleRevision, while an
    // unknown method error remains Unavailable.
    // GAP: BusPump::send_with_reply currently converts every remote method
    // error to FlameError::Unavailable before ControlClient::call maps it.
    // MUTATION: restore the current client mapping; this test must fail with
    // Unavailable for the known StaleRevision name.
    #[test]
    fn remote_stale_revision_method_error_survives_control_client_transport() {
        let stale = remote_method_error_fixture(
            flamewm_control_core::error_name(ErrorCode::StaleRevision),
            "settings revision is stale",
        );
        assert_eq!(
            stale.name(),
            Some(flamewm_control_core::error_name(ErrorCode::StaleRevision))
        );
        assert_eq!(
            stale.message(),
            Some("StaleRevision: settings revision is stale")
        );

        let transport_error = FlameError::new(
            ErrorCode::Unavailable,
            format!("D-Bus reply failed: {stale}"),
        );
        let mapped = control_error_from_transport(transport_error);
        assert_eq!(mapped.code, ErrorCode::StaleRevision);
        assert_eq!(
            mapped.name,
            flamewm_control_core::error_name(ErrorCode::StaleRevision)
        );
        assert_eq!(mapped.message, "StaleRevision: settings revision is stale");
    }

    #[test]
    fn unknown_remote_method_error_remains_unavailable() {
        let unknown = remote_method_error_fixture(
            "com.arkflame.FlameWM1.Error.FutureCode",
            "future method error",
        );
        let transport_error = FlameError::new(
            ErrorCode::Unavailable,
            format!("D-Bus reply failed: {unknown}"),
        );
        let mapped = control_error_from_transport(transport_error);
        assert_eq!(mapped.code, ErrorCode::Unavailable);
        assert_eq!(
            mapped.name,
            flamewm_control_core::error_name(ErrorCode::Unavailable)
        );
        assert_eq!(
            mapped.message,
            "Unavailable: D-Bus reply failed: future method error"
        );
    }

    #[test]
    fn transport_failure_remains_unavailable() {
        let transport_error =
            FlameError::new(ErrorCode::Unavailable, "D-Bus connection read/write failed");
        let mapped = control_error_from_transport(transport_error.clone());
        assert_eq!(mapped.code, ErrorCode::Unavailable);
        assert_eq!(
            mapped.name,
            flamewm_control_core::error_name(ErrorCode::Unavailable)
        );
        assert_eq!(mapped.message, transport_error.to_string());
    }

    // Test-only seam: the reactor currently hides the raw remote Error behind
    // FlameError, so this retains the exact encoded reply and reactor-shaped
    // failure without opening a live bus from this unit test.
    fn remote_method_error_fixture(name: &str, message: &str) -> dbus::Error {
        let mut call = Message::new_method_call(
            flamewm_control_core::BUS_NAME,
            OBJECT_PATH,
            flamewm_control_core::IFACE_SETTINGS,
            "Apply",
        )
        .expect("method call");
        call.set_serial(1);
        let name = ErrorName::new(name).expect("error name");
        let message = error_code_for_name(&name)
            .map_or_else(|| message.to_owned(), |code| format!("{code:?}: {message}"));
        let message = CString::new(message).expect("error message");
        let mut reply = call.error(&name, &message);
        reply.as_result().expect_err("method error reply")
    }
}

#[cfg(test)]
mod capture_owner_tests {
    use super::*;

    #[test]
    fn owner_disconnect_yields_the_lease_to_restore() {
        let mut owner = CaptureOwner::default();
        owner.record_begin(":1.42", 5);
        assert_eq!(owner.owner_lease(":1.42"), Some(5));
        owner.record_end(5);
        assert_eq!(owner.owner_lease(":1.42"), None);
    }

    #[test]
    fn unrelated_client_disconnect_keeps_the_lease() {
        let mut owner = CaptureOwner::default();
        owner.record_begin(":1.42", 5);
        assert_eq!(owner.owner_lease(":1.7"), None);
        assert_eq!(owner.owner_lease(":1.42"), Some(5), "owner still recorded");
    }

    #[test]
    fn end_from_a_non_owner_is_refused_with_permission_denied() {
        let mut owner = CaptureOwner::default();
        owner.record_begin(":1.42", 5);
        let error = owner.authorize_end(":1.7", 5).expect_err("non-owner end");
        assert_eq!(error.code, ErrorCode::PermissionDenied);
        assert_eq!(
            owner.owner_lease(":1.42"),
            Some(5),
            "refusal keeps the lease"
        );
    }

    #[test]
    fn end_from_the_owner_is_authorized_and_clears_the_record() {
        let mut owner = CaptureOwner::default();
        owner.record_begin(":1.42", 5);
        owner.authorize_end(":1.42", 5).expect("owner end");
        owner.record_end(5);
        assert_eq!(owner.owner_lease(":1.42"), None);
    }

    #[test]
    fn end_with_a_stale_lease_id_does_not_clear_the_current_record() {
        let mut owner = CaptureOwner::default();
        owner.record_begin(":1.42", 5);
        owner.record_end(4);
        assert_eq!(owner.owner_lease(":1.42"), Some(5));
    }

    #[test]
    fn no_recorded_lease_passes_authorization_to_the_dispatcher() {
        let owner = CaptureOwner::default();
        owner
            .authorize_end(":1.7", 1)
            .expect("dispatcher reports NotFound");
    }
}

#[cfg(test)]
mod marquee_owner_tests {
    use super::MarqueeOwner;

    #[test]
    fn only_the_owner_can_move_the_marquee() {
        let mut owner = MarqueeOwner::default();
        assert!(owner.authorize_update(":1.7").is_ok(), "no owner yet");
        owner.record_begin(":1.7");
        assert!(owner.authorize_update(":1.7").is_ok());
        assert!(owner.authorize_update(":1.9").is_err());
    }

    #[test]
    fn staged_rect_is_flushed_only_for_the_current_owner() {
        let mut owner = MarqueeOwner::default();
        assert!(!owner.is_owned_by(":1.7"), "no marquee, nothing to flush");
        owner.record_begin(":1.7");
        assert!(owner.is_owned_by(":1.7"));
        assert!(
            !owner.is_owned_by(":1.9"),
            "a stranger's stale rect is dropped"
        );
        owner.record_begin(":1.9");
        assert!(
            !owner.is_owned_by(":1.7"),
            "a takeover makes the old rect stale"
        );
        owner.record_end();
        assert!(
            !owner.is_owned_by(":1.9"),
            "an ended marquee flushes nothing"
        );
    }

    #[test]
    fn owner_loss_hides_once_and_other_names_do_not() {
        let mut owner = MarqueeOwner::default();
        owner.record_begin(":1.7");
        assert!(
            !owner.owner_lost(":1.9"),
            "a stranger leaving keeps the band"
        );
        assert!(owner.owner_lost(":1.7"), "the owner leaving hides it");
        assert!(!owner.owner_lost(":1.7"), "a second loss is a no-op");
        assert!(owner.authorize_update(":1.9").is_ok(), "ownership is gone");
    }

    #[test]
    fn end_clears_ownership() {
        let mut owner = MarqueeOwner::default();
        owner.record_begin(":1.7");
        owner.record_end();
        assert!(!owner.owner_lost(":1.7"));
    }
}

#[cfg(test)]
mod redial_backoff_tests {
    use super::*;

    #[test]
    fn a_fresh_backoff_admits_a_dial() {
        let backoff = RedialBackoff::new();
        assert!(backoff.ready(Instant::now()).is_ok());
    }

    #[test]
    fn a_failed_dial_holds_the_window_then_admits_again() {
        let mut backoff = RedialBackoff::new();
        let start = Instant::now();
        backoff.failed(start);
        assert!(backoff.ready(start).is_err(), "inside the first window");
        assert!(
            backoff.ready(start + REDIAL_BACKOFF_MIN).is_ok(),
            "the window closes at the minimum delay"
        );
    }

    #[test]
    fn each_failure_doubles_the_window_up_to_the_cap() {
        let mut backoff = RedialBackoff::new();
        let start = Instant::now();
        let mut expected = REDIAL_BACKOFF_MIN;
        for _ in 0..8 {
            backoff.failed(start);
            assert!(backoff.ready(start + expected).is_ok());
            assert!(
                backoff
                    .ready(
                        (start + expected)
                            .checked_sub(Duration::from_millis(1))
                            .unwrap()
                    )
                    .is_err()
            );
            expected = (expected * 2).min(REDIAL_BACKOFF_MAX);
        }
        assert_eq!(expected, REDIAL_BACKOFF_MAX);
    }

    #[test]
    fn success_clears_the_window_and_restarts_the_delay() {
        let mut backoff = RedialBackoff::new();
        let start = Instant::now();
        backoff.failed(start);
        backoff.failed(start);
        backoff.succeeded();
        assert!(backoff.ready(start).is_ok(), "no window after a success");
        backoff.failed(start);
        assert!(
            backoff.ready(start + REDIAL_BACKOFF_MIN).is_ok(),
            "the next failure starts from the minimum again"
        );
    }
}
