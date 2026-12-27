//! `org.freedesktop.impl.portal.ScreenCast` surface of the `FlameWM` portal backend.
//!
//! Precedent: `.vendor/cosmic-epoch/xdg-desktop-portal-cosmic/src/screencast.rs` serves the same
//! calls (`CreateSession`, `SelectSources`, `Start`) and streams frames through `PipeWire`. `FlameWM` has no
//! `PipeWire` stream owner wired to the wire yet (`docs/backlog/remaining-audit.md`, decision D-portal), so
//! `Start` is still refused with response 2 (other failure) and empty results: `Answer` has no
//! variant that carries a node id. `CreateSession` and `SelectSources` drive the real session
//! table (`session`, S0), so the frontend gets honest session handles and phase errors. The start
//! path itself (lock, consent, stream open) is real and tested; a started stream is torn down
//! before the refusal is sent, so no stream runs unreported.
//!
//! `session` (S0, S1) holds the state machine and the fail-closed gate, `frame_sink` (S2) holds the
//! frame seam. `docs/VENDOR_FUSION_PORTAL_PLAN.md` has the slice order; the interface is not
//! advertised by `flamewm.portal` until a routed run proves frames (S5).
#![cfg_attr(not(test), allow(dead_code))]

mod frame_sink;
mod session;
mod stream;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use flamewm_dbus_reactor::{Message, MessageItem, MessageItemDict, MessageType};

use crate::record::FrameSource;
use frame_sink::{Delivery, FeedError, PullDecision, feed_one, pull_decision};
use session::{
    ConsentGate, ConsentSource, FailClosed, LockState, Refusal, SelectOpts, SessionTable,
};
use stream::{NoConnection, StreamBackend, StreamTable};

pub use stream::refresh_hz_from_millihz;

pub const INTERFACE: &str = "org.freedesktop.impl.portal.ScreenCast";
pub const MEMBERS: [&str; 3] = ["CreateSession", "SelectSources", "Start"];
pub const REFUSAL: &str = "ScreenCast is not supported: no PipeWire stream owner in FlameWM";
/// `org.freedesktop.impl.portal.Session`: the backend side of `Close` on a session handle.
pub const SESSION_INTERFACE: &str = "org.freedesktop.impl.portal.Session";
/// Match rule for `NameOwnerChanged`. Added once at startup; a caller whose unique name vanishes
/// ends all its sessions, which frees its slots under `session::MAX_SESSIONS`.
pub const OWNER_WATCH_RULE: &str = "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg2=''";
/// Match rule for the screensaver's lock state. The caller adds it at startup next to
/// `OWNER_WATCH_RULE`; without it no lock transition reaches the backend.
#[allow(dead_code)] // clippy: no caller in this crate; the startup wiring that adds it is pending
pub const SCREENSAVER_RULE: &str =
    "type='signal',interface='org.freedesktop.ScreenSaver',member='ActiveChanged'";
/// Screensaver interfaces whose `ActiveChanged(b)` drives the capture lock.
pub const SCREENSAVER_INTERFACES: [&str; 2] =
    ["org.freedesktop.ScreenSaver", "org.gnome.ScreenSaver"];
/// `org.freedesktop.impl.portal.Request`: the object a reply-owing call is answered on. `Close`
/// on it cancels the call.
pub const REQUEST_INTERFACE: &str = "org.freedesktop.impl.portal.Request";

/// True when `(interface, member)` is one of the `ScreenCast` calls this backend answers.
pub fn is_call(interface: &str, member: &str) -> bool {
    interface == INTERFACE && MEMBERS.contains(&member)
}

/// What the portal sends back for one `ScreenCast` or Session call.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// Response 0 with `session_handle` (type `s`) in results.
    Created(String),
    /// Response 0 with empty results.
    Ok,
    /// Response 2 with empty results.
    Refused,
    /// `Session.Close` acknowledged: a method return with no body.
    Closed,
    /// A bus error reply: the call names a session or object this backend does not serve to
    /// this caller.
    Error {
        name: &'static str,
        text: &'static str,
    },
}

/// Object path the `ScreenCast` interface is served on.
pub const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
/// Bus name of the message bus daemon: the only sender of genuine `NameOwnerChanged` signals.
pub const BUS_DAEMON: &str = "org.freedesktop.DBus";
const UNKNOWN_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";

/// True when a `ScreenCast` call arrived on the portal object path.
pub fn on_portal_path(path: Option<&str>) -> bool {
    path == Some(PORTAL_PATH)
}

/// True when a signal sender is the bus daemon. A unicast signal from a peer can claim any
/// `NameOwnerChanged` body, so only the daemon's own name may end a caller's sessions.
pub fn from_bus_daemon(sender: Option<&str>) -> bool {
    sender == Some(BUS_DAEMON)
}

/// Capture lock as the backend sees it. `locker` is the peer whose `ActiveChanged(true)` set it:
/// only that peer may clear it from the bus, so a bystander cannot re-open capture.
#[derive(Default)]
struct LockWatch {
    locked: bool,
    locker: Option<String>,
}

impl LockState for LockWatch {
    fn locked(&self) -> bool {
        self.locked
    }
}

/// Most request-map entries one session may hold. A healthy session holds two (Create, Select),
/// so the cap only limits a caller that keeps sending calls against one session.
pub const MAX_REQUESTS_PER_SESSION: usize = 4;

/// True while a session holding `held` request entries may record one more.
pub fn request_slot_free(held: usize) -> bool {
    held < MAX_REQUESTS_PER_SESSION
}

/// The `ScreenCast` surface: one session table, keyed by handle and bound to the caller's bus name,
/// plus the consent source every start asks and the stream owner that holds each started
/// session's stream.
pub struct Backend {
    table: SessionTable,
    /// The per-start consent answer. `None` keeps `FailClosed`: no start without a consent source.
    consent: Option<Box<dyn ConsentSource>>,
    lock: LockWatch,
    streams: StreamTable,
    /// Request object path -> (owner, session) for the call that created or moved the session.
    requests: HashMap<String, (String, String)>,
    /// When the server loop must wake to sweep, or `None` while no session is live. Armed from
    /// the latest session activity, so an idle process wakes once and expires its sessions.
    expiry: Option<Instant>,
    /// Refresh of the output the screencast reads, in whole Hz. 0 = unknown, which caps nothing
    /// and keeps the 60 fps default. Set by `set_output_refresh_hz` where the output is known.
    output_refresh_hz: u32,
}

impl Default for Backend {
    fn default() -> Self {
        Self::new()
    }
}

impl Backend {
    /// Fail-closed: no consent source and no `PipeWire` connection, so no stream can open.
    pub fn new() -> Self {
        Self {
            table: SessionTable::default(),
            consent: None,
            lock: LockWatch::default(),
            streams: StreamTable::new(Box::new(NoConnection)),
            requests: HashMap::new(),
            expiry: None,
            output_refresh_hz: 0,
        }
    }

    /// Records the refresh of the output being captured, in whole Hz (0 = unknown). Streams opened
    /// after this are paced at `consumer_fps(0, hz)`, and a consumer call passing 0 falls back to it.
    pub fn set_output_refresh_hz(&mut self, hz: u32) {
        self.output_refresh_hz = hz;
    }

    /// Whether a `Start` for this message could open a stream. It must name a caller, sit on the
    /// portal object, and pass the lock gate with a consent source wired. Otherwise `answer` or
    /// `start_session` refuses it before any stream opens, so the output refresh read for it would
    /// never be used. Read-only: consent is not asked here, and the checks stay in `start_session`.
    pub fn start_may_open(&self, message: &Message) -> bool {
        let on_portal = message
            .path()
            .is_some_and(|path| on_portal_path(Some(&*path)));
        message.sender().is_some() && on_portal && !self.lock.locked() && self.consent.is_some()
    }

    /// A backend with a consent source and a stream owner wired in.
    pub fn wired(consent: Box<dyn ConsentSource>, streams: Box<dyn StreamBackend>) -> Self {
        Self {
            consent: Some(consent),
            streams: StreamTable::new(streams),
            ..Self::new()
        }
    }

    /// Trusted lock source (in-process compositor). Locking ends every session and stream; the
    /// unlock clears the state. Returns how many sessions ended.
    pub fn set_locked(&mut self, locked: bool) -> usize {
        self.lock.locked = locked;
        self.lock.locker = None;
        if locked { self.lock_transition() } else { 0 }
    }

    /// One `ActiveChanged(active)` from a screensaver peer. Locking is accepted from any peer,
    /// which fails closed (a spoofed lock only ends captures). Unlocking is accepted only from the
    /// peer that locked. Returns how many sessions ended.
    pub fn screensaver_changed(&mut self, sender: &str, active: bool) -> usize {
        if active {
            self.lock.locked = true;
            self.lock.locker = Some(sender.to_owned());
            return self.lock_transition();
        }
        if self.lock.locked && self.lock.locker.as_deref() == Some(sender) {
            self.lock.locked = false;
            self.lock.locker = None;
        }
        0
    }

    /// Ends idle sessions (unstarted for `IDLE_TIMEOUT`, or started without a delivered frame or a
    /// connected consumer for that long) and their streams. A started stream with a connected
    /// consumer is kept alive here, so a static screen (no frames) does not expire it. Runs on
    /// every call and whenever `next_expiry` fires in the server loop. Returns how many sessions
    /// ended.
    pub fn sweep(&mut self, now: Instant) -> usize {
        let streams = &self.streams;
        self.table
            .touch_started_where(now, |handle| streams.consumer_connected(handle));
        let ended = self.table.expire_idle(now, session::IDLE_TIMEOUT);
        self.reconcile();
        self.arm_expiry(now);
        ended
    }

    /// When the server loop should next wake to sweep, or `None` when no session is live (wait
    /// unbounded). Pure: it reads the armed deadline and never reads the clock.
    pub fn next_expiry(&self) -> Option<Instant> {
        if self.table.is_empty() {
            None
        } else {
            self.expiry
        }
    }

    /// Arms the next sweep: `now + IDLE_TIMEOUT` while a session is live, `None` after the last
    /// one ended. Every surviving session was touched within the last timeout at `now`, so this
    /// bounds their expiry from above; a later touch is caught by the sweep on the next call.
    fn arm_expiry(&mut self, now: Instant) {
        let live = !self.table.is_empty();
        self.expiry = if live {
            now.checked_add(session::IDLE_TIMEOUT)
        } else {
            None
        };
    }

    /// Brings the stream set and request map in line with the session table. Every path that
    /// ends a session funnels through here, so no stream outlives its session. Returns how many
    /// streams stopped.
    fn reconcile(&mut self) -> usize {
        let live = self.table.live_started();
        let stopped = self.streams.retain_live(&live);
        let table = &self.table;
        self.requests
            .retain(|_, (owner, session)| table.phase(session, owner).is_some());
        stopped
    }

    /// Request entries currently held for `session`. A session holds its `CreateSession` request
    /// and at most one `SelectSources` request; a repeat is refused before it reaches the table.
    fn requests_for(&self, session: &str) -> usize {
        self.requests
            .values()
            .filter(|(_, held)| held.as_str() == session)
            .count()
    }

    /// Ends one session of `owner` and its stream. False when the handle was not live for `owner`.
    fn end_session(&mut self, owner: &str, session: &str) -> bool {
        let closed = self.table.close(session, owner);
        self.reconcile();
        closed
    }

    /// `org.freedesktop.impl.portal.Request.Close`: cancels the call that created or moved the
    /// session. A started session ends with its stream. Only the session's owner may cancel it;
    /// anyone else gets the same error as an unknown request.
    pub fn request_close(&mut self, request: &str, owner: &str) -> Answer {
        let Some((request_owner, session)) = self.requests.get(request).cloned() else {
            return unknown_request();
        };
        if request_owner != owner {
            return unknown_request();
        }
        self.requests.remove(request);
        if self.end_session(owner, &session) {
            Answer::Closed
        } else {
            unknown_request()
        }
    }

    /// Delivers one frame from `source` into the stream of `session` for `owner`. The session is
    /// checked first; a revoked session tears its stream down and nothing is pulled. Then the
    /// pull is admitted: it needs a connected `PipeWire` consumer and, when `damaged`, the stream's
    /// pacer interval to have passed (`now` is a monotonic offset). A skipped pull is `Ok` and
    /// touches nothing. A delivered frame resets the session's idle clock.
    pub fn pump<S: FrameSource + ?Sized>(
        &mut self,
        source: &mut S,
        session: &str,
        owner: &str,
        now: Duration,
        damaged: bool,
    ) -> Result<(), FeedError> {
        let result: Result<bool, FeedError> = {
            let Self {
                table,
                lock,
                streams,
                ..
            } = self;
            let consumer = streams.consumer_connected(session);
            let Some(ring) = streams.ring_mut(session) else {
                return Err(FeedError::Revoked(Refusal::UnknownSession));
            };
            let delivery = Delivery {
                table: &*table,
                handle: session,
                owner,
                lock: &*lock,
            };
            match delivery
                .table
                .delivery_allowed(delivery.handle, delivery.owner, delivery.lock)
            {
                Err(refusal) => Err(FeedError::Revoked(refusal)),
                // A revoked caller is refused before the pacer is charged.
                Ok(()) => match pull_decision(consumer, &mut ring.pacer, now, damaged) {
                    PullDecision::Pull => feed_one(source, ring, &delivery).map(|()| true),
                    _ => Ok(false),
                },
            }
        };
        match &result {
            Ok(true) => {
                // Only a pull, which needs a connected consumer, resets the idle clock.
                let _ = self.table.touch(session, owner);
                self.arm_expiry(Instant::now());
            }
            Ok(false) => {}
            Err(FeedError::Revoked(_)) => {
                self.reconcile();
            }
            Err(_) => {}
        }
        result.map(|_| ())
    }

    /// Answers one call, or `None` when the message is not a `ScreenCast`, Session.Close or
    /// Request.Close call. A call without a sender is refused: no identity means no session.
    pub fn answer(&mut self, message: &Message) -> Option<Answer> {
        let interface = message.interface()?;
        let member = message.member()?;
        let interface: &str = &interface;
        let member: &str = &member;
        // Only the interfaces this backend serves reach the sweep; unrelated traffic returns first.
        let served = interface == REQUEST_INTERFACE
            || interface == SESSION_INTERFACE
            || is_call(interface, member);
        if !served {
            return None;
        }
        // Lifetime: idle sessions and their streams end after IDLE_TIMEOUT.
        self.sweep(Instant::now());
        let owner = message.sender().map(|name| name.to_string());
        if interface == REQUEST_INTERFACE && member == "Close" {
            let request = message.path().map(|path| (*path).to_owned())?;
            return Some(match owner.as_deref() {
                Some(owner) => self.request_close(&request, owner),
                None => unknown_request(),
            });
        }
        if interface == SESSION_INTERFACE && member == "Close" {
            let session = message.path().map(|path| (*path).to_owned())?;
            if !session.starts_with(session::SESSION_PATH_PREFIX) {
                return None;
            }
            // A non-owner (or unknown handle) gets the same error: no probe can tell them apart.
            let closed = match owner.as_deref() {
                Some(owner) => self.end_session(owner, &session),
                None => false,
            };
            return Some(if closed {
                Answer::Closed
            } else {
                Answer::Error {
                    name: UNKNOWN_OBJECT,
                    text: "unknown session",
                }
            });
        }
        if !is_call(interface, member) {
            return None;
        }
        let on_portal = message
            .path()
            .is_some_and(|path| on_portal_path(Some(&*path)));
        if !on_portal {
            return Some(Answer::Error {
                name: UNKNOWN_OBJECT,
                text: "ScreenCast is served on the portal object only",
            });
        }
        let items = message.get_items();
        let Some(owner) = owner else {
            eprintln!("flamewm-screenshot portal: ScreenCast {member} refused: no caller identity");
            return Some(Answer::Refused);
        };
        Some(self.dispatch(member, &owner, &items))
    }

    /// Routes one `ScreenCast` member to its handler. Only the three served members reach a
    /// handler; any other member gets the same refusal as a malformed call, with no session or
    /// stream touched.
    fn dispatch(&mut self, member: &str, owner: &str, items: &[MessageItem]) -> Answer {
        match member {
            "CreateSession" => self.create(owner, items),
            "SelectSources" => self.select(owner, items),
            "Start" => self.start(owner, items),
            _ => refuse(member, "unknown member"),
        }
    }

    /// `CreateSession(o handle, s app_id, a{sv} options)`.
    fn create(&mut self, owner: &str, items: &[MessageItem]) -> Answer {
        let [
            MessageItem::ObjectPath(request),
            MessageItem::Str(app_id),
            MessageItem::Dict(_),
        ] = items
        else {
            return refuse("CreateSession", "unexpected arguments");
        };
        let request = (**request).to_owned();
        match self.table.create(owner, app_id) {
            Ok(session) => {
                self.requests
                    .insert(request, (owner.to_owned(), session.clone()));
                self.arm_expiry(Instant::now());
                Answer::Created(session)
            }
            Err(refusal) => refuse("CreateSession", &refusal.to_string()),
        }
    }

    /// `SelectSources(o handle, o session_handle, s app_id, a{sv} options)`.
    fn select(&mut self, owner: &str, items: &[MessageItem]) -> Answer {
        let [
            MessageItem::ObjectPath(request),
            MessageItem::ObjectPath(session),
            MessageItem::Str(_),
            MessageItem::Dict(options),
        ] = items
        else {
            return refuse("SelectSources", "unexpected arguments");
        };
        let request = (**request).to_owned();
        let session = (**session).to_owned();
        if !request_slot_free(self.requests_for(&session)) {
            return refuse("SelectSources", "too many requests for this session");
        }
        let parsed = select_opts(options);
        let result = parsed.and_then(|opts| self.table.select(&session, owner, opts));
        match result {
            Ok(()) => {
                self.requests.insert(request, (owner.to_owned(), session));
                self.arm_expiry(Instant::now());
                Answer::Ok
            }
            Err(refusal) => refuse("SelectSources", &refusal.to_string()),
        }
    }

    /// `Start(o handle, o session_handle, s app_id, s parent_window, a{sv} options)`.
    fn start(&mut self, owner: &str, items: &[MessageItem]) -> Answer {
        let [
            MessageItem::ObjectPath(_),
            MessageItem::ObjectPath(session),
            MessageItem::Str(_),
            MessageItem::Str(_),
            MessageItem::Dict(_),
        ] = items
        else {
            return refuse("Start", "unexpected arguments");
        };
        let session = (**session).to_owned();
        match self.start_session(owner, &session) {
            Ok(node) => {
                // `Answer` has no variant that carries a node id yet (portal.rs matches it
                // exhaustively and is outside this slice). A stream that cannot be reported must
                // not run, so undo the start and refuse.
                self.end_session(owner, &session);
                refuse(
                    "Start",
                    &format!("stream {node} opened but the reply cannot carry it yet"),
                )
            }
            Err(refusal) => refuse("Start", &format!("{refusal}; {REFUSAL}")),
        }
    }

    /// The start path: lock check, consent for this one start, the session transition, then the
    /// stream. Returns the node id of the opened stream; the session is `Started` with that stream
    /// until it ends. A failed stream open leaves no session behind.
    fn start_session(&mut self, owner: &str, session: &str) -> Result<u32, Refusal> {
        let refresh = self.output_refresh_hz;
        let opened = {
            let Self {
                table,
                consent,
                lock,
                streams,
                ..
            } = self;
            if lock.locked() {
                return Err(Refusal::Locked);
            }
            let opts = match consent.as_deref() {
                Some(source) => {
                    let gate = ConsentGate {
                        lock: &*lock,
                        consent: source,
                    };
                    table.start(session, owner, &gate)?
                }
                None => table.start(session, owner, &FailClosed)?,
            };
            if let Ok(node) = streams.open(session, opts) {
                // A new ring starts at the 60 fps default; pace it from the stored refresh instead
                // (`consumer_fps(0, refresh)`, which is 60 when refresh is 0).
                streams.set_framerate(session, 0, refresh);
                Ok(node)
            } else {
                table.close(session, owner);
                Err(Refusal::StreamUnavailable)
            }
        };
        if opened.is_ok() {
            // The stream is live: the next sweep may end it only after a full idle timeout.
            self.expiry = Instant::now().checked_add(session::IDLE_TIMEOUT);
        }
        opened
    }

    /// Ends every session, for a lock transition. Returns how many ended. Streams end with them.
    pub fn lock_transition(&mut self) -> usize {
        let ended = self.table.close_all();
        self.reconcile();
        ended
    }

    /// Ends every session of `owner`, for when its bus name disappears. Returns how many ended.
    pub fn owner_vanished(&mut self, owner: &str) -> usize {
        let ended = self.table.close_owner(owner);
        self.reconcile();
        ended
    }

    /// Paces `session` for its consumer's negotiated framerate. `requested_fps` is 0 when the
    /// consumer sent none (paced at 60); `output_refresh_hz` is the cap, and 0 falls back to the
    /// refresh stored by `set_output_refresh_hz` (still 0 when that is unknown too). Only the
    /// session's owner may change it, and only while the session is started and the screen is
    /// unlocked; otherwise the stream keeps its current pacing.
    pub fn set_consumer_framerate(
        &mut self,
        session: &str,
        owner: &str,
        requested_fps: u32,
        output_refresh_hz: u32,
    ) -> Result<(), Refusal> {
        self.table.delivery_allowed(session, owner, &self.lock)?;
        let refresh = match output_refresh_hz {
            0 => self.output_refresh_hz,
            explicit => explicit,
        };
        if self.streams.set_framerate(session, requested_fps, refresh) {
            Ok(())
        } else {
            Err(Refusal::UnknownSession)
        }
    }

    /// Feeds a bus signal to the backend. A `NameOwnerChanged` that reports a unique name gone
    /// ends that caller's sessions; a screensaver `ActiveChanged` drives the capture lock; every
    /// other message is ignored here.
    pub fn observe_signal(&mut self, message: &Message) {
        let sender = message.sender().map(|name| name.to_string());
        if message.msg_type() == MessageType::Signal
            && let (Some(interface), Some(member)) = (message.interface(), message.member())
        {
            let interface: &str = &interface;
            let member: &str = &member;
            if let Some(active) = screensaver_active_change(interface, member, &message.get_items())
            {
                if let Some(sender) = sender.as_deref() {
                    let ended = self.screensaver_changed(sender, active);
                    eprintln!(
                        "flamewm-screenshot portal: screen {}; ended {ended} session(s)",
                        if active { "locked" } else { "unlocked" }
                    );
                }
                return;
            }
        }
        let is_owner_signal = message.msg_type() == MessageType::Signal
            && message
                .interface()
                .is_some_and(|interface| &*interface == "org.freedesktop.DBus")
            && message
                .member()
                .is_some_and(|member| &*member == "NameOwnerChanged");
        if !is_owner_signal || !from_bus_daemon(sender.as_deref()) {
            return;
        }
        if let Some(name) = name_owner_lost(&message.get_items()) {
            let ended = self.owner_vanished(&name);
            if ended > 0 {
                eprintln!(
                    "flamewm-screenshot portal: {name} left the bus; ended {ended} session(s)"
                );
            }
        }
    }
}

fn unknown_request() -> Answer {
    Answer::Error {
        name: UNKNOWN_OBJECT,
        text: "unknown request",
    }
}

/// `ActiveChanged(b)` from a screensaver interface: `Some(true)` when the screen locks,
/// `Some(false)` when it unlocks. Any other member, interface or body is `None`.
pub fn screensaver_active_change(
    interface: &str,
    member: &str,
    items: &[MessageItem],
) -> Option<bool> {
    if member != "ActiveChanged" || !SCREENSAVER_INTERFACES.contains(&interface) {
        return None;
    }
    match items {
        [MessageItem::Bool(active)] => Some(*active),
        _ => None,
    }
}

/// The unique name that a `NameOwnerChanged(name, old_owner, new_owner)` signal reports as gone:
/// the new owner is empty. Only unique names (`:` prefix) own sessions, so well-known name
/// changes return `None`. Shape mirrors `flamewm-control-dbus` `name_owner_lost`.
pub fn name_owner_lost(items: &[MessageItem]) -> Option<String> {
    match items {
        [MessageItem::Str(name), _, MessageItem::Str(new_owner)]
            if new_owner.is_empty() && name.starts_with(':') =>
        {
            Some(name.clone())
        }
        _ => None,
    }
}

/// One session's stream owner: the seam the later `PipeWire` wiring implements. `Start` is still
/// refused before an owner is created, so production has no implementation yet.
pub trait StreamOwner {
    /// Opens one stream for a started session and returns its node id.
    fn open(&mut self, opts: SelectOpts) -> Result<u32, Refusal>;
    /// Tears down the stream behind `node`. Must be idempotent: a late open is closed once.
    fn close(&mut self, node: u32);
}

/// Every event that changes one stream owner's life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerEvent {
    /// `Start` was accepted: open a stream.
    Start,
    /// The owner opened this node.
    Opened(u32),
    /// The owner failed to open, or the stream broke.
    Failure,
    /// `Session.Close` or `Request.Close` ended the session.
    SessionClose,
    /// The caller's bus name vanished.
    CallerLoss,
    /// The screen locked.
    Lock,
    /// The idle sweep ended the session.
    Expiry,
}

impl OwnerEvent {
    /// True for every event that ends the session and so must end its stream.
    pub fn closes(self) -> bool {
        matches!(
            self,
            Self::SessionClose | Self::CallerLoss | Self::Lock | Self::Expiry
        )
    }
}

/// What the owner must do for one event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerAction {
    /// Nothing changed.
    Idle,
    /// Open a stream.
    Open,
    /// Tear this node down.
    Close(u32),
}

/// Where one session's stream ownership is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OwnerState {
    /// No stream, and none opening.
    #[default]
    Closed,
    /// An open was requested and has not answered yet.
    Opening,
    /// This node is owned.
    Open(u32),
    /// A close arrived while opening: the next `Opened` must be torn down.
    Abandoned,
}

/// Pure per-session stream-owner state machine. It owns no stream: `apply` returns the action
/// the caller performs on its [`StreamOwner`], so the lifecycle is testable without `PipeWire`.
/// A close event is honoured from every live state, and a late open is never leaked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnerLifecycle {
    state: OwnerState,
}

impl OwnerLifecycle {
    pub fn state(self) -> OwnerState {
        self.state
    }

    /// One event. Pure: no clock, no I/O, no backend.
    pub fn apply(&mut self, event: OwnerEvent) -> OwnerAction {
        use OwnerAction::{Close, Idle, Open};
        use OwnerEvent as E;
        use OwnerState as S;
        match (self.state, event) {
            (S::Closed, E::Start) => {
                self.state = S::Opening;
                Open
            }
            (S::Opening, E::Opened(node)) => {
                self.state = S::Open(node);
                Idle
            }
            (S::Opening, E::Failure) => {
                self.state = S::Closed;
                Idle
            }
            (S::Opening, event) if event.closes() => {
                self.state = S::Abandoned;
                Idle
            }
            (S::Open(node), E::Failure) => {
                self.state = S::Closed;
                Close(node)
            }
            (S::Open(node), event) if event.closes() => {
                self.state = S::Closed;
                Close(node)
            }
            // A second node is a backend bug: tear it down instead of leaking it.
            (S::Open(owned), E::Opened(node)) if node != owned => Close(node),
            (S::Abandoned, E::Opened(node)) => {
                self.state = S::Closed;
                Close(node)
            }
            (S::Abandoned, E::Failure) => {
                self.state = S::Closed;
                Idle
            }
            // A second Start while opening, open or abandoned must not open another stream:
            // the session phase already refuses it, and a second node would leak the first.
            _ => Idle,
        }
    }

    /// Applies one event and performs its action on `owner`. Returns the node when the event
    /// completed an open.
    pub fn step(
        &mut self,
        event: OwnerEvent,
        owner: &mut dyn StreamOwner,
        opts: SelectOpts,
    ) -> Result<Option<u32>, Refusal> {
        match self.apply(event) {
            OwnerAction::Idle => Ok(None),
            OwnerAction::Open => match owner.open(opts) {
                Ok(node) => {
                    let _ = self.apply(OwnerEvent::Opened(node));
                    Ok(Some(node))
                }
                Err(refusal) => {
                    let _ = self.apply(OwnerEvent::Failure);
                    Err(refusal)
                }
            },
            OwnerAction::Close(node) => {
                owner.close(node);
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod owner_tests {
    use super::tests::{create_items, select_call_items, start_call_items};
    use super::*;

    fn signal(name: &str, old: &str, new: &str) -> Vec<MessageItem> {
        vec![
            MessageItem::Str(name.into()),
            MessageItem::Str(old.into()),
            MessageItem::Str(new.into()),
        ]
    }

    #[test]
    fn owner_signals_are_trusted_only_from_the_bus_daemon() {
        assert!(from_bus_daemon(Some("org.freedesktop.DBus")));
        // A unicast spoof from a peer claims the same signal but has its own sender.
        assert!(!from_bus_daemon(Some(":1.77")));
        assert!(!from_bus_daemon(None));
    }

    #[test]
    fn screencast_calls_are_served_on_the_portal_path_only() {
        assert!(on_portal_path(Some("/org/freedesktop/portal/desktop")));
        assert!(!on_portal_path(Some(
            "/org/freedesktop/portal/desktop/session/flamewm/00"
        )));
        assert!(!on_portal_path(None));
    }

    #[test]
    fn only_a_vanished_unique_name_is_reported() {
        assert_eq!(
            name_owner_lost(&signal(":1.30", ":1.30", "")),
            Some(":1.30".to_owned())
        );
        // Ownership moved, not lost.
        assert_eq!(name_owner_lost(&signal(":1.30", ":1.30", ":1.31")), None);
        // A well-known name cannot own a session.
        assert_eq!(
            name_owner_lost(&signal("org.example.Svc", ":1.5", "")),
            None
        );
        // Wrong shape: too few items, or a non-string name.
        assert_eq!(name_owner_lost(&[MessageItem::Str(":1.30".into())]), None);
        assert_eq!(
            name_owner_lost(&[
                MessageItem::UInt32(1),
                MessageItem::Str(":1.30".into()),
                MessageItem::Str(String::new()),
            ]),
            None
        );
    }

    #[test]
    fn vanished_caller_frees_its_sessions_and_the_slot_cap() {
        let mut backend = Backend::new();
        // Fill the table to the cap: one session per caller, so every caller holds one slot.
        for index in 0..session::MAX_SESSIONS {
            let owner = format!(":1.{}", 100 + index);
            backend
                .table
                .create_with_token(&owner, "org.example.App", [index as u8; 16])
                .unwrap();
        }
        assert_eq!(backend.table.len(), session::MAX_SESSIONS);
        assert_eq!(
            backend
                .table
                .create_with_token(":1.999", "org.example.App", [0xee; 16]),
            Err(Refusal::TooManySessions)
        );

        assert_eq!(backend.owner_vanished(":1.100"), 1);
        assert_eq!(backend.table.len(), session::MAX_SESSIONS - 1);
        let reopened = backend
            .table
            .create_with_token(":1.999", "org.example.App", [0xee; 16]);
        assert!(reopened.is_ok());
    }

    #[test]
    fn vanished_caller_only_loses_its_own_sessions() {
        let mut backend = Backend::new();
        backend
            .table
            .create_with_token(":1.1", "org.example.A", [1; 16])
            .unwrap();
        backend
            .table
            .create_with_token(":1.1", "org.example.B", [2; 16])
            .unwrap();
        backend
            .table
            .create_with_token(":1.2", "org.example.A", [3; 16])
            .unwrap();
        assert_eq!(backend.owner_vanished(":1.1"), 2);
        assert_eq!(backend.table.len(), 1);
        assert_eq!(backend.owner_vanished(":1.1"), 0);
    }

    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    const OWNER: &str = ":1.60";
    const CREATE_REQUEST: &str = "/org/freedesktop/portal/desktop/request/x";

    /// Grants every start.
    struct Grant;
    impl session::ConsentSource for Grant {
        fn decide(&self, _req: &session::CaptureRequest) -> session::Consent {
            session::Consent::Granted
        }
    }

    /// Declines every start.
    struct Decline;
    impl session::ConsentSource for Decline {
        fn decide(&self, _req: &session::CaptureRequest) -> session::Consent {
            session::Consent::Declined
        }
    }

    /// Every stream the backend destroyed, in order.
    #[derive(Clone, Default)]
    struct Destroyed(Rc<RefCell<Vec<String>>>);

    struct FakeStreams {
        destroyed: Destroyed,
        next: u32,
        /// Shared switch for whether a `PipeWire` consumer is attached to every stream.
        connected: Rc<Cell<bool>>,
    }

    impl StreamBackend for FakeStreams {
        fn create(&mut self, _handle: &str, _opts: SelectOpts) -> Result<u32, stream::StreamError> {
            self.next += 1;
            Ok(self.next)
        }

        fn destroy(&mut self, handle: &str) {
            self.destroyed.0.borrow_mut().push(handle.to_owned());
        }

        fn consumer_connected(&self, _handle: &str) -> bool {
            self.connected.get()
        }
    }

    /// A frame source that always yields one 2x2 RGBA frame.
    struct Solid;

    impl FrameSource for Solid {
        fn next_frame(&mut self) -> Result<crate::capture::Image, String> {
            Ok(crate::capture::Image {
                width: 2,
                height: 2,
                rgba: vec![7; 16],
                captured_at: Instant::now(),
            })
        }
    }

    fn wired(consent: Box<dyn session::ConsentSource>, destroyed: &Destroyed) -> Backend {
        wired_with_consumer(consent, destroyed, Rc::new(Cell::new(true)))
    }

    fn wired_with_consumer(
        consent: Box<dyn session::ConsentSource>,
        destroyed: &Destroyed,
        connected: Rc<Cell<bool>>,
    ) -> Backend {
        Backend::wired(
            consent,
            Box::new(FakeStreams {
                destroyed: destroyed.clone(),
                next: 40,
                connected,
            }),
        )
    }

    /// Creates and selects one session for `owner`, returning its handle.
    fn selected(backend: &mut Backend, owner: &str, app: &str) -> String {
        let Answer::Created(session) = backend.create(owner, &create_items(app)) else {
            panic!("create must succeed");
        };
        assert_eq!(
            backend.select(owner, &select_call_items(&session)),
            Answer::Ok
        );
        session
    }

    /// Creates, selects and starts one session for `owner`, returning its handle.
    fn started(backend: &mut Backend, owner: &str, app: &str) -> String {
        let session = selected(backend, owner, app);
        backend
            .start_session(owner, &session)
            .expect("start must open a stream");
        session
    }

    #[test]
    fn a_declined_start_opens_no_stream_and_stays_selected() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Decline), &destroyed);
        let session = selected(&mut backend, OWNER, "org.example.Declined");
        assert_eq!(
            backend.start_session(OWNER, &session),
            Err(Refusal::ConsentDeclined)
        );
        assert_eq!(backend.streams.len(), 0);
        assert!(matches!(
            backend.table.phase(&session, OWNER),
            Some(session::Phase::Selected(_))
        ));
    }

    #[test]
    fn no_consent_source_means_no_stream_even_with_a_stream_owner() {
        let destroyed = Destroyed::default();
        let mut backend = Backend::wired(
            Box::new(Decline),
            Box::new(FakeStreams {
                destroyed: destroyed.clone(),
                next: 0,
                connected: Rc::new(Cell::new(false)),
            }),
        );
        backend.consent = None;
        let session = selected(&mut backend, OWNER, "org.example.NoConsent");
        assert_eq!(
            backend.start_session(OWNER, &session),
            Err(Refusal::NoConsentSource)
        );
        assert_eq!(backend.streams.len(), 0);
    }

    #[test]
    fn failed_stream_open_leaves_no_started_session() {
        let mut backend = Backend::wired(Box::new(Grant), Box::new(stream::NoConnection));
        let session = selected(&mut backend, OWNER, "org.example.NoPipe");
        assert_eq!(
            backend.start_session(OWNER, &session),
            Err(Refusal::StreamUnavailable)
        );
        assert_eq!(backend.table.phase(&session, OWNER), None);
        assert_eq!(backend.streams.len(), 0);
    }

    #[test]
    fn a_start_reply_is_refused_and_its_stream_is_torn_down() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Grant), &destroyed);
        let session = selected(&mut backend, OWNER, "org.example.Reply");
        assert_eq!(
            backend.start(OWNER, &start_call_items(&session)),
            Answer::Refused
        );
        assert_eq!(backend.streams.len(), 0);
        assert_eq!(
            destroyed.0.borrow().as_slice(),
            std::slice::from_ref(&session)
        );
        assert_eq!(backend.table.phase(&session, OWNER), None);
    }

    #[test]
    fn consumer_framerate_applies_only_to_the_callers_live_stream() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Grant), &destroyed);
        let session = started(&mut backend, OWNER, "org.example.Pacing");
        backend.set_output_refresh_hz(30);
        assert_eq!(
            backend.set_consumer_framerate(&session, OWNER, 25, 0),
            Ok(())
        );
        assert_eq!(
            backend.set_consumer_framerate(&session, ":1.61", 25, 0),
            Err(Refusal::UnknownSession)
        );
        assert_eq!(
            backend.set_consumer_framerate(&session, OWNER, 25, 60),
            Ok(())
        );
    }

    #[test]
    fn locking_revokes_every_started_stream_and_session() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Grant), &destroyed);
        let session = started(&mut backend, OWNER, "org.example.Lock");
        assert!(backend.streams.contains(&session));
        assert_eq!(backend.screensaver_changed(":1.61", true), 1);
        assert_eq!(backend.streams.len(), 0);
        assert_eq!(backend.table.phase(&session, OWNER), None);
        assert_eq!(
            destroyed.0.borrow().as_slice(),
            std::slice::from_ref(&session)
        );
    }

    #[test]
    fn only_the_peer_that_locked_can_unlock() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Grant), &destroyed);
        backend.screensaver_changed(":1.62", true);
        backend.screensaver_changed(":1.99", false);
        let session = selected(&mut backend, OWNER, "org.example.Unlock");
        assert_eq!(backend.start_session(OWNER, &session), Err(Refusal::Locked));
        backend.screensaver_changed(":1.62", false);
        assert!(backend.start_session(OWNER, &session).is_ok());
    }

    #[test]
    fn trusted_lock_source_also_revokes_and_clears() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Grant), &destroyed);
        let session = started(&mut backend, OWNER, "org.example.Trusted");
        assert_eq!(backend.set_locked(true), 1);
        assert_eq!(backend.streams.len(), 0);
        assert_eq!(backend.set_locked(false), 0);
        let again = selected(&mut backend, OWNER, "org.example.Trusted2");
        assert!(backend.start_session(OWNER, &again).is_ok());
        assert_eq!(
            destroyed.0.borrow().len(),
            1,
            "{session} was torn down once"
        );
    }

    #[test]
    fn request_close_cancels_the_call_and_its_stream() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Grant), &destroyed);
        let Answer::Created(session) = backend.create(OWNER, &create_items("org.example.Cancel"))
        else {
            panic!("create must succeed");
        };
        assert_eq!(
            backend.select(OWNER, &select_call_items(&session)),
            Answer::Ok
        );
        backend.start_session(OWNER, &session).unwrap();
        assert_eq!(backend.request_close(CREATE_REQUEST, OWNER), Answer::Closed);
        assert_eq!(backend.streams.len(), 0);
        assert_eq!(backend.table.phase(&session, OWNER), None);
        // The request is gone: a second cancel names nothing.
        assert!(matches!(
            backend.request_close(CREATE_REQUEST, OWNER),
            Answer::Error { .. }
        ));
    }

    #[test]
    fn request_close_from_another_caller_is_refused() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Grant), &destroyed);
        let Answer::Created(session) = backend.create(OWNER, &create_items("org.example.Foreign"))
        else {
            panic!("create must succeed");
        };
        assert_eq!(
            backend.select(OWNER, &select_call_items(&session)),
            Answer::Ok
        );
        backend.start_session(OWNER, &session).unwrap();
        assert!(matches!(
            backend.request_close(CREATE_REQUEST, ":1.63"),
            Answer::Error { .. }
        ));
        assert!(backend.streams.contains(&session));
        assert_eq!(destroyed.0.borrow().len(), 0);
    }

    #[test]
    fn repeated_select_on_a_selected_session_records_no_request() {
        let mut backend = Backend::new();
        let Answer::Created(session) = backend.create(OWNER, &create_items("org.example.Twice"))
        else {
            panic!("create must succeed");
        };
        assert_eq!(
            backend.select(OWNER, &select_call_items(&session)),
            Answer::Ok
        );
        let held = backend.requests.len();
        // A state refusal (wrong phase) is a portal refusal, the same as every other SelectSources
        // refusal in `select`; `Answer::Error` is reserved for unknown objects.
        assert_eq!(
            backend.select(OWNER, &select_call_items(&session)),
            Answer::Refused
        );
        assert_eq!(backend.requests.len(), held);
    }

    #[test]
    fn request_cap_refuses_select_once_the_session_is_full() {
        assert!(request_slot_free(0));
        assert!(request_slot_free(MAX_REQUESTS_PER_SESSION - 1));
        assert!(!request_slot_free(MAX_REQUESTS_PER_SESSION));

        let mut backend = Backend::new();
        let Answer::Created(session) = backend.create(OWNER, &create_items("org.example.Cap"))
        else {
            panic!("create must succeed");
        };
        for n in 0..MAX_REQUESTS_PER_SESSION {
            let path = format!("/org/freedesktop/portal/desktop/request/fill{n}");
            backend
                .requests
                .insert(path, (OWNER.to_owned(), session.clone()));
        }
        let held = backend.requests.len();
        // The cap check runs before the table sees the call: a portal refusal, not a bus error.
        assert_eq!(
            backend.select(OWNER, &select_call_items(&session)),
            Answer::Refused
        );
        assert_eq!(backend.requests.len(), held);
        assert!(backend.table.phase(&session, OWNER).is_some());
    }

    #[test]
    fn idle_started_stream_is_torn_down_by_the_sweep() {
        let destroyed = Destroyed::default();
        // No consumer is connected, so nothing reads the stream and the sweep may end it.
        let mut backend =
            wired_with_consumer(Box::new(Grant), &destroyed, Rc::new(Cell::new(false)));
        let session = started(&mut backend, OWNER, "org.example.Idle");
        let later = Instant::now() + session::IDLE_TIMEOUT * 2;
        assert_eq!(backend.sweep(later), 1);
        assert_eq!(backend.streams.len(), 0);
        assert_eq!(
            destroyed.0.borrow().as_slice(),
            std::slice::from_ref(&session)
        );
    }

    #[test]
    fn connected_consumer_keeps_an_idle_started_stream_alive() {
        let destroyed = Destroyed::default();
        let connected = Rc::new(Cell::new(true));
        let mut backend = wired_with_consumer(Box::new(Grant), &destroyed, connected.clone());
        let session = started(&mut backend, OWNER, "org.example.StaticScreen");
        // A static screen delivers no frame, yet the consumer is still reading: the stream lives.
        let later = Instant::now() + session::IDLE_TIMEOUT * 2;
        assert_eq!(backend.sweep(later), 0);
        assert!(backend.streams.contains(&session));
        assert!(backend.next_expiry().is_some());
        // Once the consumer leaves, the idle clock runs from the last sweep that saw it.
        connected.set(false);
        let gone = later + session::IDLE_TIMEOUT * 2;
        assert_eq!(backend.sweep(gone), 1);
        assert_eq!(backend.streams.len(), 0);
        assert_eq!(destroyed.0.borrow().as_slice(), [session]);
    }

    #[test]
    fn the_expiry_deadline_is_armed_while_a_session_lives_and_cleared_after_it() {
        let mut backend = Backend::new();
        assert_eq!(backend.next_expiry(), None);
        let session = selected(&mut backend, OWNER, "org.example.Expiry");
        let deadline = backend
            .next_expiry()
            .expect("a live session arms a deadline");
        assert!(deadline > Instant::now());
        assert!(deadline <= Instant::now() + session::IDLE_TIMEOUT);
        // Before the deadline the sweep keeps the session and re-arms the poll.
        assert_eq!(
            backend.sweep(deadline.checked_sub(Duration::from_secs(1)).unwrap()),
            0
        );
        assert!(backend.next_expiry().is_some());
        // At the deadline it ends the session and disarms the poll.
        assert_eq!(backend.sweep(deadline), 1);
        assert_eq!(backend.table.phase(&session, OWNER), None);
        assert_eq!(backend.next_expiry(), None);
    }

    #[test]
    fn the_armed_deadline_ends_an_idle_started_stream() {
        let destroyed = Destroyed::default();
        let mut backend =
            wired_with_consumer(Box::new(Grant), &destroyed, Rc::new(Cell::new(false)));
        let session = started(&mut backend, OWNER, "org.example.Deadline");
        let deadline = backend
            .next_expiry()
            .expect("a started session arms a deadline");
        assert_eq!(backend.sweep(deadline), 1);
        assert_eq!(backend.streams.len(), 0);
        assert_eq!(destroyed.0.borrow().as_slice(), [session]);
        assert_eq!(backend.next_expiry(), None);
    }

    #[test]
    fn next_expiry_reads_state_only() {
        let mut backend = Backend::new();
        selected(&mut backend, OWNER, "org.example.Pure");
        assert_eq!(backend.next_expiry(), backend.next_expiry());
    }

    #[test]
    fn a_vanished_owner_takes_its_stream_down() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Grant), &destroyed);
        started(&mut backend, OWNER, "org.example.Gone");
        assert_eq!(backend.owner_vanished(OWNER), 1);
        assert_eq!(backend.streams.len(), 0);
    }

    fn ring_len(backend: &mut Backend, session: &str) -> usize {
        backend.streams.ring_mut(session).unwrap().len()
    }

    #[test]
    fn pump_delivers_only_into_a_live_stream() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Grant), &destroyed);
        let session = started(&mut backend, OWNER, "org.example.Pump");
        let t0 = Duration::ZERO;
        assert!(backend.pump(&mut Solid, &session, OWNER, t0, true).is_ok());
        assert_eq!(ring_len(&mut backend, &session), 1);
        // A foreign caller pulls nothing and does not disturb the owner's stream.
        assert_eq!(
            backend.pump(&mut Solid, &session, ":1.64", t0, true),
            Err(FeedError::Revoked(Refusal::UnknownSession))
        );
        assert!(backend.streams.contains(&session));
        // A lock revokes the stream, so the next pull is refused before any capture.
        backend.screensaver_changed(":1.65", true);
        assert_eq!(
            backend.pump(&mut Solid, &session, OWNER, t0, true),
            Err(FeedError::Revoked(Refusal::UnknownSession))
        );
    }

    #[test]
    fn pump_pulls_nothing_without_a_connected_consumer() {
        let destroyed = Destroyed::default();
        let connected = Rc::new(Cell::new(false));
        let mut backend = wired_with_consumer(Box::new(Grant), &destroyed, connected.clone());
        let session = started(&mut backend, OWNER, "org.example.NoConsumer");
        let t0 = Duration::ZERO;
        assert!(backend.pump(&mut Solid, &session, OWNER, t0, true).is_ok());
        assert_eq!(ring_len(&mut backend, &session), 0);
        // The skipped pull did not charge the pacer, so a consumer arriving at the same instant
        // gets its frame at once, and the idle clock was not reset by the skip.
        connected.set(true);
        assert!(backend.pump(&mut Solid, &session, OWNER, t0, true).is_ok());
        assert_eq!(ring_len(&mut backend, &session), 1);
    }

    #[test]
    fn pump_is_paced_and_skips_undamaged_screens() {
        let destroyed = Destroyed::default();
        let mut backend = wired(Box::new(Grant), &destroyed);
        let session = started(&mut backend, OWNER, "org.example.Paced");
        let at = |ms: u64| Duration::from_millis(ms);
        assert!(
            backend
                .pump(&mut Solid, &session, OWNER, at(0), false)
                .is_ok()
        );
        assert_eq!(ring_len(&mut backend, &session), 0);
        assert!(
            backend
                .pump(&mut Solid, &session, OWNER, at(0), true)
                .is_ok()
        );
        assert_eq!(ring_len(&mut backend, &session), 1);
        // The default rate is 60 fps (about 16.7 ms): 1 ms later is too soon.
        assert!(
            backend
                .pump(&mut Solid, &session, OWNER, at(1), true)
                .is_ok()
        );
        assert_eq!(ring_len(&mut backend, &session), 1);
        assert!(
            backend
                .pump(&mut Solid, &session, OWNER, at(17), true)
                .is_ok()
        );
        assert_eq!(ring_len(&mut backend, &session), 2);
    }

    #[test]
    fn only_screensaver_active_changed_with_a_bool_drives_the_lock() {
        let on = [MessageItem::Bool(true)];
        assert_eq!(
            screensaver_active_change("org.freedesktop.ScreenSaver", "ActiveChanged", &on),
            Some(true)
        );
        assert_eq!(
            screensaver_active_change(
                "org.gnome.ScreenSaver",
                "ActiveChanged",
                &[MessageItem::Bool(false)]
            ),
            Some(false)
        );
        assert_eq!(
            screensaver_active_change("org.example.Other", "ActiveChanged", &on),
            None
        );
        assert_eq!(
            screensaver_active_change("org.freedesktop.ScreenSaver", "WakeUpScreen", &[]),
            None
        );
        assert_eq!(
            screensaver_active_change(
                "org.freedesktop.ScreenSaver",
                "ActiveChanged",
                &[MessageItem::Str("1".into())]
            ),
            None
        );
    }
}

fn refuse(member: &str, why: &str) -> Answer {
    eprintln!("flamewm-screenshot portal: ScreenCast {member} refused: {why}");
    Answer::Refused
}

/// Parses `SelectSources` options. Absent keys take the portal defaults; a key of the wrong type
/// is refused. `restore_token` and `persist_mode` are parsed for shape only: persisted consent is
/// never honoured, so a restore token has no effect.
fn select_opts(options: &MessageItemDict) -> Result<SelectOpts, Refusal> {
    let opts = SelectOpts::parse(
        option_u32(options, "types")?,
        option_u32(options, "cursor_mode")?,
        option_u32(options, "persist_mode")?,
    )?;
    Ok(opts
        .with_output(option_u32(options, "output")?)
        .with_restore_token_offered(option_present(options, "restore_token")))
}

/// True when `key` is a name in an `a{sv}` dictionary, whatever its value.
fn option_present(options: &MessageItemDict, key: &'static str) -> bool {
    options
        .clone()
        .into_vec()
        .into_iter()
        .any(|(name, _)| matches!(name, MessageItem::Str(n) if n == key))
}

/// The `u` value under `key` in an `a{sv}` dictionary, or `None` when the key is absent.
fn option_u32(options: &MessageItemDict, key: &'static str) -> Result<Option<u32>, Refusal> {
    for (name, value) in options.clone().into_vec() {
        let MessageItem::Str(name) = name else {
            continue;
        };
        if name != key {
            continue;
        }
        let mut inner = value;
        while let MessageItem::Variant(next) = inner {
            inner = *next;
        }
        return match inner {
            MessageItem::UInt32(value) => Ok(Some(value)),
            _ => Err(Refusal::InvalidOption(key)),
        };
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portal;
    use flamewm_dbus_reactor::{MessageItemDict, Signature};

    #[test]
    fn every_screencast_call_is_recognised() {
        for member in MEMBERS {
            assert!(is_call(INTERFACE, member), "{member} must be served");
        }
    }

    #[test]
    fn unknown_member_is_refused_without_touching_state() {
        let mut backend = Backend::new();
        assert_eq!(
            backend.dispatch("OpenPipeWireRemote", "caller", &[]),
            Answer::Refused
        );
        assert_eq!(backend.table.len(), 0);
        assert_eq!(backend.requests.len(), 0);
        assert_eq!(backend.streams.len(), 0);
    }

    #[test]
    fn output_and_restore_token_are_parsed_but_grant_nothing() {
        let dict = options(vec![
            ("output", MessageItem::UInt32(7)),
            ("restore_token", MessageItem::Str("tok".into())),
        ]);
        let opts = select_opts(&dict).unwrap();
        assert_eq!(opts.output, Some(7));
        assert!(opts.restore_token_offered);
        let plain = SelectOpts::parse(None, None, None).unwrap();
        assert_eq!(opts.sources, plain.sources);
        assert_eq!(opts.persist, plain.persist);
        let bad = options(vec![("output", MessageItem::Str("x".into()))]);
        assert!(select_opts(&bad).is_err());
        assert!(!select_opts(&options(vec![])).unwrap().restore_token_offered);
    }

    #[test]
    fn screenshot_and_unknown_calls_are_not_screencast() {
        assert!(!is_call(
            "org.freedesktop.impl.portal.Screenshot",
            "Screenshot"
        ));
        assert!(!is_call(INTERFACE, "OpenPipeWireRemote"));
        assert!(!is_call("org.freedesktop.impl.portal.ScreenCastX", "Start"));
    }

    #[test]
    fn refusal_is_response_two_without_streams() {
        let items = portal::reply_items(portal::RESPONSE_OTHER, None).unwrap();
        assert_eq!(items[0], MessageItem::UInt32(2));
    }

    fn options(entries: Vec<(&str, MessageItem)>) -> MessageItemDict {
        let v = entries
            .into_iter()
            .map(|(k, value)| {
                (
                    MessageItem::Str(k.into()),
                    MessageItem::Variant(Box::new(value)),
                )
            })
            .collect();
        MessageItemDict::new(
            v,
            Signature::new("s").unwrap(),
            Signature::new("v").unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn absent_select_options_take_defaults() {
        let opts = select_opts(&options(vec![])).unwrap();
        assert_eq!(opts, SelectOpts::parse(None, None, None).unwrap());
    }

    #[test]
    fn select_options_parse_typed_values() {
        let dict = options(vec![
            ("types", MessageItem::UInt32(2)),
            ("cursor_mode", MessageItem::UInt32(2)),
            ("persist_mode", MessageItem::UInt32(0)),
        ]);
        let opts = select_opts(&dict).unwrap();
        assert_eq!(opts.sources.bits(), 2);
    }

    #[test]
    fn wrongly_typed_or_out_of_range_options_are_refused() {
        let wrong_type = options(vec![("types", MessageItem::Str("1".into()))]);
        assert_eq!(
            select_opts(&wrong_type),
            Err(Refusal::InvalidOption("types"))
        );
        let out_of_range = options(vec![("cursor_mode", MessageItem::UInt32(9))]);
        assert_eq!(
            select_opts(&out_of_range),
            Err(Refusal::InvalidOption("cursor_mode"))
        );
    }

    #[test]
    fn start_without_a_stream_owner_is_refused() {
        let mut backend = Backend::new();
        let owner = ":1.30";
        let Answer::Created(session) = backend.create(owner, &create_items("org.example.App"))
        else {
            panic!("create must succeed for a named caller");
        };
        let select_items = select_call_items(&session);
        assert_eq!(backend.select(owner, &select_items), Answer::Ok);
        assert_eq!(
            backend.start(owner, &start_call_items(&session)),
            Answer::Refused
        );
        // Still selected, never started: a refused start must not leave a started session.
        assert!(backend.table.phase(&session, owner).is_some());
        assert_eq!(
            backend
                .table
                .delivery_allowed(&session, owner, &NeverLocked),
            Err(Refusal::WrongPhase)
        );
    }

    #[test]
    fn create_refuses_a_second_session_for_the_same_app() {
        let mut backend = Backend::new();
        let owner = ":1.31";
        let items = create_items("org.example.App");
        assert!(matches!(backend.create(owner, &items), Answer::Created(_)));
        assert_eq!(backend.create(owner, &items), Answer::Refused);
    }

    #[test]
    fn another_caller_cannot_select_or_start_a_session() {
        let mut backend = Backend::new();
        let Answer::Created(session) = backend.create(":1.32", &create_items("org.example.App"))
        else {
            panic!("create must succeed");
        };
        assert_eq!(
            backend.select(":1.33", &select_call_items(&session)),
            Answer::Refused
        );
        assert_eq!(
            backend.start(":1.33", &start_call_items(&session)),
            Answer::Refused
        );
    }

    #[test]
    fn empty_app_id_callers_get_separate_sessions() {
        let mut backend = Backend::new();
        assert!(matches!(
            backend.create(":1.34", &create_items("")),
            Answer::Created(_)
        ));
        assert!(matches!(
            backend.create(":1.35", &create_items("")),
            Answer::Created(_)
        ));
    }

    #[test]
    fn lock_transition_ends_every_session() {
        let mut backend = Backend::new();
        assert!(matches!(
            backend.create(":1.36", &create_items("a")),
            Answer::Created(_)
        ));
        assert_eq!(backend.lock_transition(), 1);
        assert_eq!(backend.lock_transition(), 0);
    }

    struct NeverLocked;
    impl session::LockState for NeverLocked {
        fn locked(&self) -> bool {
            false
        }
    }

    pub(super) fn create_items(app_id: &str) -> Vec<MessageItem> {
        vec![
            MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/x")),
            MessageItem::Str(app_id.into()),
            MessageItem::Dict(options(vec![])),
        ]
    }

    pub(super) fn select_call_items(session: &str) -> Vec<MessageItem> {
        vec![
            MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/y")),
            MessageItem::ObjectPath(dbus_path(session)),
            MessageItem::Str("org.example.App".into()),
            MessageItem::Dict(options(vec![])),
        ]
    }

    pub(super) fn start_call_items(session: &str) -> Vec<MessageItem> {
        vec![
            MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/z")),
            MessageItem::ObjectPath(dbus_path(session)),
            MessageItem::Str("org.example.App".into()),
            MessageItem::Str(String::new()),
            MessageItem::Dict(options(vec![])),
        ]
    }

    fn dbus_path(p: &str) -> flamewm_dbus_reactor::Path<'static> {
        flamewm_dbus_reactor::Path::new(p.to_owned()).unwrap()
    }
}

#[cfg(test)]
mod owner_lifecycle_tests {
    use super::*;

    /// A stream owner that records every call instead of touching `PipeWire`.
    #[derive(Default)]
    struct Recording {
        opened: Vec<SelectOpts>,
        closed: Vec<u32>,
        next: u32,
        fail: bool,
    }

    impl StreamOwner for Recording {
        fn open(&mut self, opts: SelectOpts) -> Result<u32, Refusal> {
            if self.fail {
                return Err(Refusal::StreamUnavailable);
            }
            self.opened.push(opts);
            self.next += 1;
            Ok(self.next)
        }

        fn close(&mut self, node: u32) {
            self.closed.push(node);
        }
    }

    fn opts() -> SelectOpts {
        SelectOpts::parse(None, None, None).unwrap()
    }

    const CLOSE_EVENTS: [OwnerEvent; 4] = [
        OwnerEvent::SessionClose,
        OwnerEvent::CallerLoss,
        OwnerEvent::Lock,
        OwnerEvent::Expiry,
    ];

    #[test]
    fn start_opens_once_and_the_opened_node_is_owned() {
        let mut lifecycle = OwnerLifecycle::default();
        assert_eq!(lifecycle.apply(OwnerEvent::Start), OwnerAction::Open);
        assert_eq!(lifecycle.state(), OwnerState::Opening);
        // A second Start while opening must not open a second stream.
        assert_eq!(lifecycle.apply(OwnerEvent::Start), OwnerAction::Idle);
        assert_eq!(lifecycle.apply(OwnerEvent::Opened(7)), OwnerAction::Idle);
        assert_eq!(lifecycle.state(), OwnerState::Open(7));
        assert_eq!(lifecycle.apply(OwnerEvent::Start), OwnerAction::Idle);
        assert_eq!(lifecycle.state(), OwnerState::Open(7));
    }

    #[test]
    fn every_close_event_tears_down_an_open_stream() {
        for event in CLOSE_EVENTS {
            let mut lifecycle = OwnerLifecycle::default();
            lifecycle.apply(OwnerEvent::Start);
            lifecycle.apply(OwnerEvent::Opened(9));
            assert_eq!(lifecycle.apply(event), OwnerAction::Close(9), "{event:?}");
            assert_eq!(lifecycle.state(), OwnerState::Closed, "{event:?}");
            // Once closed the same event changes nothing.
            assert_eq!(lifecycle.apply(event), OwnerAction::Idle, "{event:?}");
        }
    }

    #[test]
    fn close_while_opening_abandons_the_late_node() {
        let mut lifecycle = OwnerLifecycle::default();
        lifecycle.apply(OwnerEvent::Start);
        assert_eq!(lifecycle.apply(OwnerEvent::Lock), OwnerAction::Idle);
        assert_eq!(lifecycle.state(), OwnerState::Abandoned);
        // The open completes after the close: its node is torn down, never leaked.
        assert_eq!(
            lifecycle.apply(OwnerEvent::Opened(4)),
            OwnerAction::Close(4)
        );
        assert_eq!(lifecycle.state(), OwnerState::Closed);
        // A failed open after abandonment leaves nothing pending.
        let mut lifecycle = OwnerLifecycle::default();
        lifecycle.apply(OwnerEvent::Start);
        lifecycle.apply(OwnerEvent::Expiry);
        assert_eq!(lifecycle.apply(OwnerEvent::Failure), OwnerAction::Idle);
        assert_eq!(lifecycle.state(), OwnerState::Closed);
    }

    #[test]
    fn failure_while_open_tears_the_stream_down() {
        let mut lifecycle = OwnerLifecycle::default();
        lifecycle.apply(OwnerEvent::Start);
        lifecycle.apply(OwnerEvent::Opened(2));
        assert_eq!(lifecycle.apply(OwnerEvent::Failure), OwnerAction::Close(2));
        assert_eq!(lifecycle.state(), OwnerState::Closed);
    }

    #[test]
    fn failure_while_opening_leaves_nothing_to_close() {
        let mut lifecycle = OwnerLifecycle::default();
        lifecycle.apply(OwnerEvent::Start);
        assert_eq!(lifecycle.apply(OwnerEvent::Failure), OwnerAction::Idle);
        assert_eq!(lifecycle.state(), OwnerState::Closed);
    }

    #[test]
    fn events_on_a_closed_lifecycle_are_inert() {
        for event in [
            OwnerEvent::Opened(1),
            OwnerEvent::Failure,
            OwnerEvent::SessionClose,
            OwnerEvent::CallerLoss,
            OwnerEvent::Lock,
            OwnerEvent::Expiry,
        ] {
            let mut lifecycle = OwnerLifecycle::default();
            assert_eq!(lifecycle.apply(event), OwnerAction::Idle, "{event:?}");
            assert_eq!(lifecycle.state(), OwnerState::Closed, "{event:?}");
        }
    }

    #[test]
    fn a_stray_second_node_is_closed_and_the_owned_one_kept() {
        let mut lifecycle = OwnerLifecycle::default();
        lifecycle.apply(OwnerEvent::Start);
        lifecycle.apply(OwnerEvent::Opened(3));
        assert_eq!(lifecycle.apply(OwnerEvent::Opened(3)), OwnerAction::Idle);
        assert_eq!(
            lifecycle.apply(OwnerEvent::Opened(4)),
            OwnerAction::Close(4)
        );
        assert_eq!(lifecycle.state(), OwnerState::Open(3));
    }

    #[test]
    fn step_drives_the_owner_through_open_and_close() {
        let mut owner = Recording::default();
        let mut lifecycle = OwnerLifecycle::default();
        assert_eq!(
            lifecycle.step(OwnerEvent::Start, &mut owner, opts()),
            Ok(Some(1))
        );
        assert_eq!(owner.opened.as_slice(), [opts()]);
        assert_eq!(lifecycle.state(), OwnerState::Open(1));
        assert_eq!(
            lifecycle.step(OwnerEvent::Expiry, &mut owner, opts()),
            Ok(None)
        );
        assert_eq!(owner.closed.as_slice(), [1]);
        assert_eq!(lifecycle.state(), OwnerState::Closed);
    }

    #[test]
    fn a_failed_open_returns_the_lifecycle_to_closed() {
        let mut owner = Recording {
            fail: true,
            ..Recording::default()
        };
        let mut lifecycle = OwnerLifecycle::default();
        assert_eq!(
            lifecycle.step(OwnerEvent::Start, &mut owner, opts()),
            Err(Refusal::StreamUnavailable)
        );
        assert_eq!(lifecycle.state(), OwnerState::Closed);
        assert_eq!(owner.opened.len(), 0);
    }
}
