//! libdbus-backed, external-reactor D-Bus pump.
//!
//! `FlameWM` deliberately does not use `dbus-tokio` or a second event loop. The `FlameWM` desktop backend
//! registers `watch()` with its own `MainLoopPort`, then calls `on_ready()` when that fd fires.
//! After each turn it re-reads `watch()` and adjusts the engine registration if libdbus changed the
//! read/write interest.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub use dbus::arg::messageitem::{MessageItem, MessageItemArray, MessageItemDict};
/// Lazy argument walking (`Message::iter_init`) for callers that must not decode a whole reply.
pub use dbus::arg::{ArgType, Iter};
use dbus::channel::{BusType, Channel, Watch, default_reply};
pub use dbus::{Message, MessageType, Path, Signature};
use flamewm_api::ports::FdEvents;
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_integrations_core::dispatcher::MAX_DISPATCH_PER_TURN;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::os::fd::BorrowedFd;

mod notify;
pub use notify::{NotifyRequest, escape_markup};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusKind {
    Session,
    System,
}

impl BusKind {
    const fn native(self) -> BusType {
        match self {
            Self::Session => BusType::Session,
            Self::System => BusType::System,
        }
    }
}

const WAKE_PATH: &str = "/org/flamewm/DbusReactor";
const WAKE_INTERFACE: &str = "org.flamewm.DbusReactor";
const WAKE_MEMBER: &str = "Wake";

/// Expiry bound on an asynchronous `AddMatch`/`RemoveMatch` acknowledgment. Match registration is
/// a local daemon operation, so a healthy bus answers immediately; this bound only decides when a
/// pending request is reported [`MatchCallOutcome::Expired`] instead of waiting forever. It never
/// blocks the reactor thread: [`BusPump::add_match`] only queues the call, and
/// [`BusPump::poll_match_calls`] expires stale entries once per turn. Two seconds matches the
/// tray's own `AddMatch` call and stays well below libdbus's 25 s default.
const MATCH_CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// Default bound on the blocking `RequestName` round-trip in [`BusPump::own_name`]. It suits startup,
/// where nothing else waits. A caller on a reactor thread must pass a shorter bound to
/// [`BusPump::own_name_within`]; the bound only caps how long a slow or hung daemon can stall the
/// caller, and it stays below libdbus's 25 s default.
const NAME_CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// The bus daemon's own sender name on the session and system buses.
pub const BUS_DAEMON: &str = "org.freedesktop.DBus";

/// True only for a message the bus daemon itself sent.
///
/// The daemon's signals are matched by `sender='org.freedesktop.DBus'` rules, but a match rule only
/// filters broadcasts: any peer may address a signal of its own to this connection's unique name,
/// and the bus then stamps the peer's unique name in `sender`. Everything a `NameOwnerChanged`
/// handler destroys (items, sessions, capture leases, a provider's availability) must therefore
/// check that the signal came from the daemon, not merely that it carries the daemon's interface.
#[must_use]
pub fn from_bus_daemon(sender: Option<&str>) -> bool {
    sender == Some(BUS_DAEMON)
}

/// [`from_bus_daemon`] applied to a message's `sender` field.
#[must_use]
pub fn sent_by_bus_daemon(message: &Message) -> bool {
    from_bus_daemon(message.sender().as_deref())
}

/// True for the wake sent by [`BusPump::wake_reactor`]. The wake signature (object,
/// interface, member) is public, and any peer can address a signal of its own to our unique name
/// with it, so the sender must also be our own unique name: the bus stamps that on messages our
/// connection sends and stamps the peer's unique name on spoofs.
fn is_own_wake(message: &Message, own_unique_name: Option<&str>) -> bool {
    message.msg_type() == MessageType::Signal
        && message.path().is_some_and(|path| &*path == WAKE_PATH)
        && message
            .interface()
            .is_some_and(|interface| &*interface == WAKE_INTERFACE)
        && message
            .member()
            .is_some_and(|member| &*member == WAKE_MEMBER)
        && own_unique_name.is_some_and(|own| message.sender().is_some_and(|sender| &*sender == own))
}

/// The unicast signal that [`BusPump::wake_reactor`] sends to our own unique name. Pure: the caller
/// stamps the sender when the bus delivers it.
///
/// A signal, not a method call: the default system policy (`<deny send_type="method_call"/>`) denies
/// method calls to any destination, including this connection itself, while signals stay allowed.
/// Signals need no reply, so no `NO_REPLY_EXPECTED` flag is set.
fn wake_message(unique: &str) -> FlameResult<Message> {
    let mut wake = Message::new_signal(WAKE_PATH, WAKE_INTERFACE, WAKE_MEMBER)
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?;
    let destination = dbus::strings::BusName::new(unique)
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?;
    wake.set_destination(Some(destination));
    Ok(wake)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusWatch {
    pub fd: i32,
    pub events: FdEvents,
    /// Identity of the connection behind `fd`, unique per [`BusPump`] in the process. A closed
    /// descriptor's number can be reused by a new connection, so `fd` alone does not identify it.
    /// Zero for a watch that no pump owns.
    pub generation: u64,
}

/// Counter behind [`BusPump::generation`]. Starts at 1 so zero stays reserved for watches no pump owns.
static PUMP_GENERATION: AtomicU64 = AtomicU64::new(1);

impl From<BusWatch> for flamewm_reactor::BusFdState {
    fn from(watch: BusWatch) -> Self {
        Self {
            fd: watch.fd,
            readable: watch.events.contains(FdEvents::READABLE),
            writable: watch.events.contains(FdEvents::WRITABLE),
            generation: watch.generation,
        }
    }
}

pub enum MessageDisposition {
    Handled,
    Reply(Message),
    Unhandled,
}

/// Outcome of a `RequestName` call made without queueing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameRequest {
    /// This connection holds the name: it became the primary owner, or already was.
    Owned,
    /// Another connection holds the name (or the daemon refused it); carries the daemon's result code.
    Taken(u32),
}

/// One libdbus connection whose I/O is driven by the engine's reactor.
pub struct BusPump {
    // Shared with each live `MatchSubscription` so dropping the last subscription handle can
    // send `RemoveMatch` even if the pump owner went first (and releases the connection if it
    // was the last reference). `Rc` confines pumps and subscriptions to the reactor thread,
    // the same confinement as `flamewm-reactor`'s owned wakes.
    channel: Rc<Channel>,
    // One owner for the serial -> completion map of pending match calls. Shared with the
    // subscriptions so an explicit or drop-time `RemoveMatch` is acknowledged the same way.
    calls: Rc<MatchCalls>,
    // Set once the fd has been handed to a reactor through `watch()`. Only then does a blocking
    // call need a wake afterwards (see `rearm_after_call`); an unwatched pump is never driven by fd
    // readiness, so a wake would only pile up unread in its queue.
    watched: Cell<bool>,
    // Stamped on every watch this pump hands out (see `BusWatch::generation`).
    generation: u64,
    // Quiet fd handed out by `watch_or_quiet` once the connection is gone. Never readable, so a
    // closed connection cannot keep the reactor waking on a hangup it can no longer read.
    quiet: DormantWatch,
    // Whether libdbus still held outbound bytes after the last read/write pass of `on_ready`: the
    // socket refused them, which means the bus is not reading this connection. Publishers consult it.
    outbound_blocked: Cell<bool>,
    // Set once `watch_or_quiet` has reported a lost watch, so a source that stays registered is logged once.
    watch_lost_reported: Cell<bool>,
}

impl BusPump {
    /// Connection establishment has no caller-side bound. libdbus waits for an unresponsive daemon with
    /// its own default timeout (about 25 s), so this stalls the calling thread that long on a hung bus.
    /// Reactor threads that must stay responsive use [`PendingConnect`] instead. Steady-state I/O is
    /// nonblocking and externally driven.
    pub fn connect(kind: BusKind) -> FlameResult<Self> {
        open_channel(kind).and_then(Self::adopt)
    }

    /// Takes ownership of a connection opened by [`open_channel`] or handed over by [`PendingConnect`].
    fn adopt(channel: Channel) -> FlameResult<Self> {
        Ok(Self {
            channel: Rc::new(channel),
            calls: Rc::new(MatchCalls::default()),
            watched: Cell::new(false),
            generation: PUMP_GENERATION.fetch_add(1, Ordering::Relaxed),
            quiet: DormantWatch::new()?,
            outbound_blocked: Cell::new(false),
            watch_lost_reported: Cell::new(false),
        })
    }

    #[must_use]
    pub fn unique_name(&self) -> Option<&str> {
        self.channel.unique_name()
    }

    /// Opens a private connection to `address` and registers on it. Used for test buses such as a
    /// private `dbus-daemon`; production code uses [`BusPump::connect`].
    pub fn connect_address(address: &str) -> FlameResult<Self> {
        let mut channel = Channel::open_private(address).map_err(map_dbus_error)?;
        channel.register().map_err(map_dbus_error)?;
        channel.set_watch_enabled(true);
        ensure_watchable(&mut channel)?;
        Self::adopt(channel)
    }

    /// The fd and interest the reactor must poll. Handing it out marks this connection as
    /// fd-driven, which is what makes a later blocking call re-arm the reactor.
    ///
    /// # Errors
    ///
    /// Returns an error once the bus has closed this connection. Its fd is then no longer ours to poll:
    /// libdbus closes it and the number can be reused, so a stale watch would drive the wrong file.
    /// [`Self::connect`] already proved the fd exists, so the underlying `Channel::watch` cannot reach
    /// its unwrap on a live connection.
    pub fn watch(&self) -> FlameResult<BusWatch> {
        if !self.is_connected() {
            return Err(FlameError::unavailable("D-Bus connection closed"));
        }
        self.watched.set(true);
        Ok(BusWatch {
            generation: self.generation,
            ..watch_contract(self.channel.watch())
        })
    }

    /// [`Self::watch`] for a caller that registers one fd for the connection's lifetime and cannot
    /// propagate an error. A closed connection yields a quiet fd that never reports readiness, so the
    /// reactor stays idle instead of spinning on a dead descriptor. Such a caller has no wake of its own
    /// after the close: it must check [`Self::is_connected`] and reconnect, or it stays quiet.
    #[must_use]
    pub fn watch_or_quiet(&self) -> BusWatch {
        self.watch().unwrap_or_else(|error| {
            if !self.watch_lost_reported.replace(true) {
                flamewm_api::diag_eprintln!(
                    "flamewm: D-Bus watch lost, its reactor source stays quiet: {error}"
                );
            }
            self.quiet.watch(None)
        })
    }

    /// Whether libdbus still held outbound bytes after the last read/write pass, meaning the socket
    /// refused them. A publisher that sees `true` should stop queuing broadcasts: the bus is not reading
    /// this connection, and every queued message is charged to it until it is read.
    #[must_use]
    pub fn outbound_blocked(&self) -> bool {
        self.outbound_blocked.get()
    }

    /// Nonblocking read/write + bounded raw message drain. The raw-visit budget is a hard CPU bound;
    /// unhandled messages count toward it just like useful messages.
    pub fn on_ready(
        &self,
        mut handler: impl FnMut(&Message) -> MessageDisposition,
    ) -> FlameResult<usize> {
        // A closed connection has no fd to drive any more. Reporting it here, before any libdbus I/O,
        // is what tells a quiet-fd client to drop its registration and re-dial.
        if !self.is_connected() {
            return Err(FlameError::unavailable("D-Bus connection closed"));
        }
        self.channel
            .read_write(Some(Duration::ZERO))
            .map_err(|()| FlameError::unavailable("D-Bus connection read/write failed"))?;
        self.outbound_blocked
            .set(self.channel.has_messages_to_send());

        let mut visited = 0;
        while visited < MAX_DISPATCH_PER_TURN {
            let Some(message) = self.channel.pop_message() else {
                break;
            };
            visited += 1;
            if is_own_wake(&message, self.unique_name()) {
                continue;
            }
            // Match-call replies are pump bookkeeping, never caller traffic: acknowledge them
            // here so a subscription can observe Ready/Failed without blocking.
            if let Some(reply_serial) = message.get_reply_serial()
                && self.calls.complete(reply_serial, &message)
            {
                continue;
            }
            match handler(&message) {
                MessageDisposition::Handled => {}
                MessageDisposition::Reply(reply) => {
                    // Same protocol rule as the default reply below: a call with
                    // `NO_REPLY_EXPECTED` must not receive a reply. Handlers build the reply from
                    // the call without inspecting that flag, so the send gate lives here.
                    // A failed reply send is logged and dropped: it must not fail the pump, which
                    // would tear down every other client and signal on this connection.
                    if !message.get_no_reply()
                        && let Err(error) = self.send(reply)
                    {
                        flamewm_api::diag_eprintln!("flamewm-dbus-reactor: reply dropped: {error}");
                    }
                }
                MessageDisposition::Unhandled => {
                    // `default_reply` (dbus 0.9) does not honour `NO_REPLY_EXPECTED`, so a
                    // no-reply call would still get an `UnknownMethod` error. Our wake is a signal,
                    // which `default_reply` never answers; a spoofed wake fails the sender check
                    // and reaches this arm, where it is ignored the same way.
                    if !message.get_no_reply()
                        && let Some(reply) = default_reply(&message)
                        && let Err(error) = self.send(reply)
                    {
                        flamewm_api::diag_eprintln!(
                            "flamewm-dbus-reactor: default reply dropped: {error}"
                        );
                    }
                }
            }
        }
        if Self::should_wake_for_backlog(visited, MAX_DISPATCH_PER_TURN) {
            self.wake_reactor()?;
        }
        Ok(visited)
    }

    /// Whether a bounded turn must re-arm the fd. Reaching the bound means `pop_message()` never
    /// returned `None`, so messages may still sit in libdbus even if the last visit was our own
    /// wake: new traffic can be queued behind it and the socket is already quiet. Re-arm
    /// conservatively. A genuinely drained backlog consumes the wake, then `pop_message()`
    /// returns `None` below the bound, so no second wake is sent.
    #[must_use]
    fn should_wake_for_backlog(visited: usize, bound: usize) -> bool {
        visited >= bound
    }

    /// A turn that hits the visit bound may leave messages inside libdbus's own queue. Those are
    /// no longer in the socket, so the fd goes quiet and the engine would never call `on_ready`
    /// again until unrelated traffic arrived. Sending ourselves a wake signal makes the socket
    /// readable again; the wake is consumed without reaching the handler. The chain ends on the
    /// first turn that visits fewer than the bound, which is when the queue is empty.
    fn wake_reactor(&self) -> FlameResult<()> {
        let Some(unique) = self.unique_name() else {
            return Ok(());
        };
        let wake = wake_message(unique)?;
        self.channel
            .send(wake)
            .map(|_| ())
            .map_err(|()| FlameError::new(ErrorCode::IoFailure, "D-Bus wake send failed"))
    }

    /// Queues a wake on this connection, so the reactor calls the owner's `on_ready` on its next turn
    /// even when no bus traffic arrives. The pump consumes the wake and it never reaches a handler.
    ///
    /// # Errors
    /// Returns the error when the wake cannot be queued.
    pub fn wake(&self) -> FlameResult<()> {
        self.wake_reactor()
    }

    /// Makes the reactor visit what a blocking call leaves behind. libdbus reads the socket while
    /// it waits for the reply, and it keeps every other message it reads in its incoming queue:
    /// only `pop_message` in [`Self::on_ready`] removes them. The reactor polls the fd
    /// level-triggered, so once that read drained the socket nothing wakes it, and the queued
    /// messages wait for unrelated traffic. A wake signal to our own name is fresh socket data,
    /// so the next turn drains the queue through the normal bounded path. The wake is queued, not
    /// dispatched, so the handler is never re-entered. Only fd-driven pumps need it: `watch()` is
    /// the only way to give the fd to the reactor. A disconnected pump is skipped; its hangup
    /// already makes the fd readable.
    fn rearm_after_call(&self) {
        if !self.watched.get() || !self.is_connected() {
            return;
        }
        if let Err(error) = self.wake_reactor() {
            flamewm_api::diag_eprintln!("flamewm-dbus-reactor: post-call wake failed: {error}");
        }
    }

    /// Blocks the calling thread until the bus fd is ready for read/write or `timeout` elapses. It
    /// does not dispatch: callers must follow with `on_ready` to drain queued messages.
    pub fn wait_ready(&self, timeout: Duration) -> FlameResult<()> {
        self.channel
            .read_write(Some(timeout))
            .map_err(|()| FlameError::unavailable("D-Bus connection read/write failed"))
    }

    /// Like [`Self::wait_ready`], but also returns once `extra` is readable, so one blocking wait
    /// covers the bus and another event source. `None` waits without limit. It neither reads nor
    /// dispatches: callers must follow with `on_ready`.
    pub fn wait_ready_or(
        &self,
        extra: BorrowedFd<'_>,
        timeout: Option<Duration>,
    ) -> FlameResult<()> {
        let watch = self.watch()?;
        let bus = flamewm_reactor::BorrowedRawFd(watch.fd);
        let mut interest = PollFlags::IN;
        if watch.events.contains(FdEvents::WRITABLE) {
            interest |= PollFlags::OUT;
        }
        // A duration too large for the kernel waits without limit.
        let timeout = timeout.and_then(|timeout| Timespec::try_from(timeout).ok());
        let mut fds = [
            PollFd::new(&bus, interest),
            PollFd::new(&extra, PollFlags::IN),
        ];
        match poll(&mut fds, timeout.as_ref()) {
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
            Err(error) => Err(FlameError::unavailable(format!(
                "D-Bus poll failed: {error}"
            ))),
        }
    }

    /// Drive queued replies to the socket before a service shuts down. The
    /// deadline bounds the delay if the bus is stalled or disconnected.
    pub fn flush_outgoing(&self, timeout: Duration) -> FlameResult<bool> {
        let deadline = Instant::now() + timeout;
        self.wait_ready(Duration::ZERO)?;
        while self.channel.has_messages_to_send() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(false);
            }
            self.wait_ready(remaining)?;
        }
        Ok(true)
    }

    /// Dispatch incoming method calls for one exported object path on this connection. Other
    /// messages remain available to the general handler, so one pump owns both client and server I/O.
    pub fn on_ready_with_object_path(
        &self,
        object_path: &str,
        mut object_handler: impl FnMut(&Message) -> MessageDisposition,
        mut handler: impl FnMut(&Message) -> MessageDisposition,
    ) -> FlameResult<usize> {
        self.on_ready(|message| {
            if message.msg_type() == dbus::MessageType::MethodCall
                && message.path().is_some_and(|path| path == object_path)
            {
                object_handler(message)
            } else {
                handler(message)
            }
        })
    }

    /// Queue an already-encoded D-Bus message. If libdbus cannot flush it immediately, `watch()`
    /// will expose WRITABLE interest and the engine adapter must update its poll registration.
    pub fn send(&self, message: Message) -> FlameResult<u32> {
        self.channel
            .send(message)
            .map_err(|()| FlameError::new(ErrorCode::IoFailure, "D-Bus message send failed"))
    }

    pub fn send_with_reply(&self, message: Message, timeout: Duration) -> FlameResult<Message> {
        self.call(message, timeout)
            .map_err(|error| FlameError::unavailable(format!("D-Bus reply failed: {error}")))
    }

    /// Blocking method call that keeps the remote error name (`dbus::Error::name`), for callers that
    /// map specific service errors (for example logind's `NoSessionForPID`). Prefer
    /// [`BusPump::send_with_reply`] when any error will do.
    pub fn call(&self, message: Message, timeout: Duration) -> Result<Message, dbus::Error> {
        let reply = self.channel.send_with_reply_and_block(message, timeout);
        self.rearm_after_call();
        reply
    }

    /// False once libdbus has seen the peer close the connection (daemon killed, socket EOF).
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.channel.is_connected()
    }

    /// Claim one well-known name before exposing the server object, with the default bound.
    pub fn own_name(&self, name: &str) -> FlameResult<()> {
        self.own_name_within(name, NAME_CALL_TIMEOUT)
    }

    /// [`Self::own_name`] with a caller-chosen bound on the blocking round trip.
    pub fn own_name_within(&self, name: &str, timeout: Duration) -> FlameResult<()> {
        match self.request_name_within(name, timeout)? {
            NameRequest::Owned => Ok(()),
            NameRequest::Taken(result) => Err(FlameError::unavailable(format!(
                "D-Bus name {name} unavailable (result {result})"
            ))),
        }
    }

    /// Asks for a well-known name without queueing, with the default bound. Unlike
    /// [`Self::own_name`], a name another connection holds is a value, not an error.
    pub fn request_name(&self, name: &str) -> FlameResult<NameRequest> {
        self.request_name_within(name, NAME_CALL_TIMEOUT)
    }

    /// [`Self::request_name`] with a caller-chosen bound on the blocking round trip.
    pub fn request_name_within(&self, name: &str, timeout: Duration) -> FlameResult<NameRequest> {
        // 0x4 = DO_NOT_QUEUE.
        self.request_name_with_flags(name, 0x4, timeout)
    }

    /// [`Self::request_name_within`] with caller-chosen `RequestName` flags.
    pub fn request_name_with_flags(
        &self,
        name: &str,
        flags: u32,
        timeout: Duration,
    ) -> FlameResult<NameRequest> {
        let call = Message::new_method_call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
        )
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
        .append2(name.to_owned(), flags);
        let reply = self.call(call, timeout).map_err(|error| {
            FlameError::unavailable(format!("D-Bus name request failed: {error}"))
        })?;
        let result: u32 = reply.read1().map_err(|error| {
            FlameError::unavailable(format!("D-Bus name request reply invalid: {error}"))
        })?;
        // 1 = primary owner; 4 = this connection already owns the name. Both mean we hold it.
        Ok(if matches!(result, 1 | 4) {
            NameRequest::Owned
        } else {
            NameRequest::Taken(result)
        })
    }

    /// Gives a well-known name back to the bus (`ReleaseName`), with the default bound. The daemon's
    /// reply code (released, unknown, not owner) is not an error here: the caller only needs the name
    /// free for the next claim.
    pub fn release_name(&self, name: &str) -> FlameResult<()> {
        let call = Message::new_method_call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "ReleaseName",
        )
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
        .append1(name.to_owned());
        self.call(call, NAME_CALL_TIMEOUT)
            .map(|_| ())
            .map_err(|error| FlameError::unavailable(format!("D-Bus name release failed: {error}")))
    }

    /// Requests registration of `rule` with the bus (`AddMatch`) and returns the owning
    /// subscription.
    ///
    /// The call only queues the request: it never blocks the reactor thread waiting for the
    /// daemon's reply. [`MatchSubscription::poll`] reports the acknowledgment, bounded by
    /// [`MATCH_CALL_TIMEOUT`] from the request. Callers that must not miss a signal between
    /// subscribing and the first drain wait for `Ready` before relying on the rule.
    ///
    /// The subscription lives exactly as long as its handle: dropping the handle
    /// — or calling [`MatchSubscription::remove`] — queues `RemoveMatch`, so a hidden or
    /// replaced surface that drops its handle stops paying dispatch for every matching signal.
    /// Identical rules are refcounted by the daemon, so one handle dropping never unregisters
    /// a rule another live handle still owns. Lossless ordering is unchanged: signals already
    /// queued by libdbus before removal are still visited by [`Self::on_ready`] turns, bounded
    /// by `MAX_DISPATCH_PER_TURN` with the backlog wake re-arming the fd.
    #[must_use = "dropping the subscription immediately sends RemoveMatch"]
    pub fn add_match(&self, rule: &str) -> FlameResult<MatchSubscription> {
        if rule.trim().is_empty() {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                "D-Bus match rule must not be empty",
            ));
        }
        let serial = self.send(match_message("AddMatch", rule)?)?;
        let add = self
            .calls
            .register(serial, Instant::now() + MATCH_CALL_TIMEOUT);
        Ok(MatchSubscription {
            channel: Rc::clone(&self.channel),
            calls: Rc::clone(&self.calls),
            rule: rule.to_owned(),
            armed: true,
            add,
        })
    }

    /// Expires pending `AddMatch`/`RemoveMatch` acknowledgments older than
    /// [`MATCH_CALL_TIMEOUT`]. Never blocks; the reactor calls it once per turn.
    pub fn poll_match_calls(&self, now: Instant) {
        self.calls.expire(now);
    }

    /// Earliest deadline among pending match calls. The reactor can arm a wake for it so
    /// [`MATCH_CALL_TIMEOUT`] expires even when the bus is silent.
    #[must_use]
    pub fn next_match_deadline(&self) -> Option<Instant> {
        self.calls.next_deadline()
    }
}

/// Opens and verifies one private connection. Blocks for as long as libdbus takes to connect and
/// authenticate, so a reactor thread must not call it directly when a hung bus would matter.
fn open_channel(kind: BusKind) -> FlameResult<Channel> {
    let mut channel = Channel::get_private(kind.native()).map_err(map_dbus_error)?;
    channel.set_watch_enabled(true);
    ensure_watchable(&mut channel)?;
    Ok(channel)
}

/// A [`BusPump::connect`] running on a worker thread, so a hung daemon cannot stall the caller. The
/// worker queues its result and then runs `notify`; the caller adopts the connection with
/// [`PendingConnect::take`] on its own thread.
pub struct PendingConnect {
    result: mpsc::Receiver<FlameResult<Channel>>,
}

impl PendingConnect {
    /// Starts the open on a new thread. `notify` runs on that thread after the result is queued, so
    /// the caller can wake its reactor.
    pub fn start(kind: BusKind, notify: impl FnOnce() + Send + 'static) -> FlameResult<Self> {
        let (sender, result) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("flamewm-dbus-connect".to_owned())
            .spawn(move || {
                let opened = open_channel(kind);
                // The receiver is gone only when the caller dropped the attempt. The unsent value
                // then drops on this thread, which closes the connection.
                let _ = sender.send(opened);
                notify();
            })
            .map_err(|error| {
                FlameError::unavailable(format!("D-Bus connect thread failed: {error}"))
            })?;
        Ok(Self { result })
    }

    /// The finished connection, or `None` while the worker still runs. Never blocks.
    #[must_use]
    pub fn take(&self) -> Option<FlameResult<BusPump>> {
        receive(&self.result, Duration::ZERO).map(|opened| opened.and_then(BusPump::adopt))
    }

    /// Waits up to `timeout` for the finished connection, then returns `None` if the worker is still
    /// running. A `None` keeps the result queued: a later `take` or `wait_for` still adopts it, so a
    /// late connection is never dropped. The stall on the caller is at most `timeout`.
    #[must_use]
    pub fn wait_for(&self, timeout: Duration) -> Option<FlameResult<BusPump>> {
        receive(&self.result, timeout).map(|opened| opened.and_then(BusPump::adopt))
    }
}

/// Reads a worker's result from `result`, waiting at most `wait` (zero means no wait). `None` means
/// the worker has not finished, and the value stays queued for the next read. A worker that ended
/// without sending a result is an error, so the caller never waits on it forever.
fn receive<T>(result: &mpsc::Receiver<FlameResult<T>>, wait: Duration) -> Option<FlameResult<T>> {
    let received = if wait.is_zero() {
        result
            .try_recv()
            .map_err(|error| error == mpsc::TryRecvError::Disconnected)
    } else {
        result
            .recv_timeout(wait)
            .map_err(|error| error == mpsc::RecvTimeoutError::Disconnected)
    };
    match received {
        Ok(opened) => Some(opened),
        // Still running: the sender is alive and the value has not arrived.
        Err(false) => None,
        Err(true) => Some(Err(FlameError::unavailable(
            "D-Bus connect thread ended without a result",
        ))),
    }
}

/// Builds an `org.freedesktop.DBus` match-management call. Pure: no bus required.
fn match_message(member: &str, rule: &str) -> FlameResult<Message> {
    Message::new_method_call(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        member,
    )
    .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))
    .map(|message| message.append1(rule.to_owned()))
}

/// Completion of one asynchronous `AddMatch`/`RemoveMatch` round-trip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchCallOutcome {
    /// Queued; the daemon has not replied yet.
    Pending,
    /// The daemon acknowledged the call.
    Ready,
    /// The daemon rejected the call, with its error text.
    Failed(String),
    /// No reply arrived within [`MATCH_CALL_TIMEOUT`].
    Expired,
}

/// One pending match-call acknowledgment, shared between the pump's serial map and its handle.
struct MatchCall {
    outcome: Rc<RefCell<MatchCallOutcome>>,
    deadline: Instant,
}

impl MatchCall {
    fn poll(&self, now: Instant) -> MatchCallOutcome {
        let mut outcome = self.outcome.borrow_mut();
        if *outcome == MatchCallOutcome::Pending && now >= self.deadline {
            *outcome = MatchCallOutcome::Expired;
        }
        (*outcome).clone()
    }

    fn local_failure(deadline: Instant, message: String) -> Self {
        Self {
            outcome: Rc::new(RefCell::new(MatchCallOutcome::Failed(message))),
            deadline,
        }
    }
}

/// The pump's serial -> completion map. Replies are matched by `get_reply_serial` in
/// [`BusPump::on_ready`]; the map is also the single place that expires stale entries.
#[derive(Default)]
struct MatchCalls {
    pending: RefCell<BTreeMap<u32, MatchCall>>,
}

impl MatchCalls {
    fn register(&self, serial: u32, deadline: Instant) -> MatchCall {
        let call = MatchCall {
            outcome: Rc::new(RefCell::new(MatchCallOutcome::Pending)),
            deadline,
        };
        self.pending.borrow_mut().insert(
            serial,
            MatchCall {
                outcome: Rc::clone(&call.outcome),
                deadline,
            },
        );
        call
    }

    /// Completes the call owning `serial` from `reply`. Returns whether this map owned the
    /// serial, so the pump can keep the reply away from the general handler.
    fn complete(&self, serial: u32, reply: &Message) -> bool {
        let call = self.pending.borrow_mut().remove(&serial);
        let Some(call) = call else {
            return false;
        };
        *call.outcome.borrow_mut() = if reply.msg_type() == MessageType::Error {
            MatchCallOutcome::Failed(
                reply
                    .get_items()
                    .into_iter()
                    .find_map(|item| match item {
                        MessageItem::Str(text) => Some(text),
                        _ => None,
                    })
                    .unwrap_or_else(|| "D-Bus match call failed".to_owned()),
            )
        } else {
            MatchCallOutcome::Ready
        };
        true
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.pending
            .borrow()
            .values()
            .map(|call| call.deadline)
            .min()
    }

    fn expire(&self, now: Instant) {
        self.pending.borrow_mut().retain(|_, call| {
            if now < call.deadline {
                return true;
            }
            let mut outcome = call.outcome.borrow_mut();
            if *outcome == MatchCallOutcome::Pending {
                *outcome = MatchCallOutcome::Expired;
            }
            false
        });
    }
}

/// One bus match rule owned by its handle; see [`BusPump::add_match`].
pub struct MatchSubscription {
    channel: Rc<Channel>,
    calls: Rc<MatchCalls>,
    rule: String,
    armed: bool,
    add: MatchCall,
}

impl MatchSubscription {
    /// The exact rule registered with the bus.
    #[must_use]
    pub fn rule(&self) -> &str {
        &self.rule
    }

    /// Whether this handle still owns its registration (false once [`Self::remove`] consumed it,
    /// even if that call failed); a dropped handle cannot be observed.
    #[must_use]
    pub fn is_armed(&self) -> bool {
        self.armed
    }

    /// Polls the `AddMatch` acknowledgment without blocking. Reports [`MatchCallOutcome::Expired`]
    /// once [`MATCH_CALL_TIMEOUT`] has elapsed without a reply.
    #[must_use]
    pub fn poll(&self, now: Instant) -> MatchCallOutcome {
        self.add.poll(now)
    }

    /// Queues `RemoveMatch` now and consumes the handle, returning its acknowledgment. Never
    /// blocks.
    ///
    /// The handle is disarmed before the send, so a failed or unanswered `RemoveMatch` is never
    /// retried by [`Drop`]: the daemon may have applied the call even though the reply was lost
    /// (timeout), and a retry would decrement the refcount of an identical rule another live
    /// handle still owns. A rule left registered by such an ambiguous failure lives only as long
    /// as the connection.
    #[must_use = "dropping the removal discards its acknowledgment"]
    pub fn remove(mut self) -> MatchRemoval {
        self.armed = false;
        MatchRemoval {
            call: self.begin_remove(),
        }
    }

    fn begin_remove(&self) -> MatchCall {
        let deadline = Instant::now() + MATCH_CALL_TIMEOUT;
        match match_message("RemoveMatch", &self.rule) {
            Ok(message) => match self.channel.send(message) {
                Ok(serial) => self.calls.register(serial, deadline),
                Err(()) => {
                    MatchCall::local_failure(deadline, "D-Bus RemoveMatch send failed".to_owned())
                }
            },
            Err(error) => MatchCall::local_failure(deadline, error.to_string()),
        }
    }
}

impl Drop for MatchSubscription {
    /// Best-effort non-blocking `RemoveMatch`: never panics, and a dead connection needs no
    /// removal because the daemon discards its rules with the connection.
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            let _ = self.begin_remove();
        }
    }
}

/// Acknowledgment of an explicit [`MatchSubscription::remove`].
pub struct MatchRemoval {
    call: MatchCall,
}

impl MatchRemoval {
    /// Polls the `RemoveMatch` acknowledgment without blocking.
    #[must_use]
    pub fn poll(&self, now: Instant) -> MatchCallOutcome {
        self.call.poll(now)
    }
}

/// The `dbus` crate records the connection's file descriptor once, when watch tracking is switched on,
/// and `Channel::watch` unwraps it. A connection that already dropped (or never registered a watch) at
/// that moment leaves it unset, so the first `watch()` panics, which aborts a `panic=abort` process (exit
/// 134 in the compositor on a login). Refuse such a connection here, as an ordinary error the caller
/// can degrade on, instead of handing out a pump whose `watch()` cannot work.
///
/// Call only directly after `set_watch_enabled(true)` with no libdbus I/O in between: the fd recorded
/// by the dbus crate is the one present at that moment, and `watch_fds` reads the same list.
fn ensure_watchable(channel: &mut Channel) -> FlameResult<()> {
    #[allow(deprecated)]
    let watches = channel
        .watch_fds()
        .map_err(|()| FlameError::unavailable("D-Bus watch list unavailable"))?;
    if watches.is_empty() || !channel.is_connected() {
        return Err(FlameError::unavailable(
            "D-Bus connection has no file descriptor to watch (bus closed the connection)",
        ));
    }
    Ok(())
}

#[must_use]
pub fn watch_contract(watch: Watch) -> BusWatch {
    let mut events = FdEvents::empty();
    if watch.read {
        events = events.union(FdEvents::READABLE);
    }
    if watch.write {
        events = events.union(FdEvents::WRITABLE);
    }
    // Error/Hangup are always useful even if libdbus currently requests no normal direction.
    events = events.union(FdEvents::ERROR).union(FdEvents::HANGUP);
    BusWatch {
        fd: watch.fd,
        events,
        generation: 0,
    }
}

fn map_dbus_error(error: dbus::Error) -> FlameError {
    FlameError::unavailable(format!("D-Bus connection failed: {error}"))
}

/// Stand-in watch for a service whose bus is absent. It owns a socketpair: the read end is what the
/// reactor polls and the peer is kept open, so the fd never reports readiness (or hangup) and an
/// unavailable service costs no wakeups. One owner for what every D-Bus provider used to spell out.
#[derive(Debug)]
pub struct DormantWatch {
    _peer: UnixStream,
    fd: UnixStream,
}

impl DormantWatch {
    /// Only socketpair creation can fail (fd exhaustion).
    pub fn new() -> FlameResult<Self> {
        let (peer, fd) = UnixStream::pair()
            .map_err(|io| FlameError::unavailable(format!("socketpair failed: {io}")))?;
        Ok(Self { _peer: peer, fd })
    }

    /// The pump's own watch when the bus is connected, otherwise the dormant fd. A pump the bus has
    /// closed also yields the dormant fd, so the reactor never polls a descriptor libdbus has released.
    #[must_use]
    pub fn watch(&self, pump: Option<&BusPump>) -> BusWatch {
        pump.and_then(|pump| pump.watch().ok())
            .unwrap_or_else(|| self.quiet_watch())
    }

    fn quiet_watch(&self) -> BusWatch {
        BusWatch {
            fd: self.fd.as_raw_fd(),
            events: FdEvents::READABLE,
            generation: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bus that is not there must be an error at connect time, never a pump whose `watch()` unwraps a
    /// missing descriptor (the compositor abort, exit 134, seen on a real laptop login).
    #[test]
    fn unreachable_bus_is_an_error_not_a_pump_that_panics_in_watch() {
        let missing = std::env::temp_dir().join("flamewm-no-such-bus-socket");
        let address = format!("unix:path={}", missing.display());
        assert!(BusPump::connect_address(&address).is_err());
    }

    /// A bounded wait on a worker that has not finished returns `None` at once, and the result the
    /// worker sends later is still delivered: a late connection is attached, never lost.
    #[test]
    fn bounded_wait_keeps_a_late_result_queued() {
        let (sender, result) = mpsc::sync_channel::<FlameResult<u32>>(1);
        assert!(receive(&result, Duration::ZERO).is_none());
        assert!(receive(&result, Duration::from_millis(5)).is_none());
        assert!(sender.send(Ok(7)).is_ok());
        assert!(matches!(
            receive(&result, Duration::from_millis(5)),
            Some(Ok(7))
        ));
        // Delivered once: a further read finds nothing queued and the sender still alive.
        assert!(receive(&result, Duration::ZERO).is_none());
    }

    /// A worker that ends without sending is reported as an error on the bounded path too, so a
    /// caller never waits out its bound for a result that cannot arrive.
    #[test]
    fn bounded_wait_reports_a_worker_that_ended_without_a_result() {
        let (sender, result) = mpsc::sync_channel::<FlameResult<u32>>(1);
        drop(sender);
        assert!(matches!(
            receive(&result, Duration::from_secs(5)),
            Some(Err(_))
        ));
        assert!(matches!(receive(&result, Duration::ZERO), Some(Err(_))));
    }

    /// An error from the worker is passed through the bounded wait unchanged.
    #[test]
    fn bounded_wait_passes_a_worker_error_through() {
        let (sender, result) = mpsc::sync_channel::<FlameResult<u32>>(1);
        assert!(sender.send(Err(FlameError::unavailable("refused"))).is_ok());
        assert!(matches!(
            receive(&result, Duration::from_millis(5)),
            Some(Err(_))
        ));
    }

    #[test]
    fn backlog_wake_accounts_for_messages_queued_behind_the_wake() {
        // `true` marks the pump's own wake; other entries are real messages. The drain stops at
        // the bound without observing an empty queue.
        fn rearm(queue: &[bool], bound: usize) -> bool {
            let mut visited = 0;
            for &_own_wake in queue {
                if visited >= bound {
                    break;
                }
                visited += 1;
            }
            BusPump::should_wake_for_backlog(visited, bound)
        }
        const BOUND: usize = 32;
        // 31 leftover messages, then the wake, then fresh traffic queued behind it: the fd is
        // quiet but the queue is not, so the next turn must be armed.
        let mut queue = vec![false; BOUND - 1];
        queue.push(true);
        queue.push(false);
        assert!(rearm(&queue, BOUND));
        // Genuinely drained backlog: the wake is consumed, then pop returns None below the bound.
        assert!(!rearm(&[true], BOUND));
        assert!(!rearm(&[], BOUND));
    }

    /// The wake behind both the backlog chain and the post-call re-arm is a unicast signal to our own
    /// name. Only our own sender can make it, so the handler never sees it and a peer cannot forge it.
    #[test]
    fn reactor_wake_is_a_unicast_signal_only_our_own_sender_can_make() {
        let own = dbus::strings::BusName::new(":1.42").expect("valid bus name");
        let mut wake = wake_message(":1.42").expect("wake");
        wake.set_sender(Some(own.clone()));
        assert_eq!(wake.msg_type(), MessageType::Signal);
        assert_eq!(wake.destination().as_deref(), Some(":1.42"));
        assert!(is_own_wake(&wake, Some(":1.42")));
        assert!(!is_own_wake(&wake, Some(":1.77")));
        assert!(!is_own_wake(&wake, None));
        // The retired method-call form is not a wake: the default system policy denies it.
        let mut call = Message::new_method_call(":1.42", WAKE_PATH, WAKE_INTERFACE, WAKE_MEMBER)
            .expect("call");
        call.set_sender(Some(own));
        assert!(!is_own_wake(&call, Some(":1.42")));
    }

    #[test]
    fn dormant_watch_polls_a_quiet_readable_fd_without_a_pump() {
        let dormant = DormantWatch::new().expect("socketpair");
        let watch = dormant.watch(None);
        assert!(watch.fd >= 0);
        assert_eq!(watch.events, FdEvents::READABLE);
        assert_eq!(dormant.watch(None), watch, "the fd is stable across calls");
    }

    #[test]
    fn dbus_watch_maps_read_write_and_always_error_hangup() {
        let watch = watch_contract(Watch {
            fd: 7,
            read: true,
            write: false,
        });
        assert_eq!(watch.fd, 7);
        assert!(watch.events.contains(FdEvents::READABLE));
        assert!(!watch.events.contains(FdEvents::WRITABLE));
        assert!(watch.events.contains(FdEvents::ERROR));
        assert!(watch.events.contains(FdEvents::HANGUP));
    }

    #[test]
    fn system_and_session_bus_are_distinct_native_targets() {
        assert_ne!(BusKind::Session.native(), BusKind::System.native());
    }

    /// A peer can unicast a forged `NameOwnerChanged`; only the daemon's own sender is proof.
    #[test]
    fn only_the_bus_daemons_own_name_is_trusted() {
        assert!(from_bus_daemon(Some(BUS_DAEMON)));
        assert!(!from_bus_daemon(Some(":1.77")));
        assert!(!from_bus_daemon(None));
    }

    /// The guard reads the message `sender` the bus stamps, never the fields a peer can copy.
    #[test]
    fn a_unicast_spoof_is_not_a_daemon_signal() {
        let with_sender = |sender: Option<&str>| {
            let mut message =
                Message::new_signal("/org/freedesktop/DBus", BUS_DAEMON, "NameOwnerChanged")
                    .expect("signal");
            if let Some(sender) = sender {
                message.set_sender(Some(
                    dbus::strings::BusName::new(sender).expect("valid bus name"),
                ));
            }
            sent_by_bus_daemon(&message)
        };
        assert!(with_sender(Some(BUS_DAEMON)));
        assert!(!with_sender(Some(":1.77")));
        assert!(!with_sender(None));
    }
}
