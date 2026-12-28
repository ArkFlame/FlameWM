//! MPRIS session-bus source adapter.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::network_manager::{item_bool, item_string, one_string, unwrap_variant};
use dbus::arg::messageitem::MessageItem;
use dbus::{Message, MessageType};
use flamewm_api::system::{MediaSnapshot, PlaybackState, SystemAction};
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_dbus_reactor::{
    BusKind, BusPump, BusWatch, DormantWatch, MatchCallOutcome, MatchSubscription,
    MessageDisposition,
};
use flamewm_integrations_core::mpris::{MediaIntent, MprisController, PlayerInfo};

pub const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";
pub const MPRIS_ROOT: &str = "/org/mpris/MediaPlayer2";
pub const MPRIS_PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";
pub const MPRIS_ROOT_INTERFACE: &str = "org.mpris.MediaPlayer2";
pub const DBUS_SERVICE: &str = "org.freedesktop.DBus";
pub const DBUS_ROOT: &str = "/org/freedesktop/DBus";
pub const DBUS_INTERFACE: &str = "org.freedesktop.DBus";
pub const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";

const NAME_OWNER_CHANGED: &str = "NameOwnerChanged";
const PROPERTIES_CHANGED: &str = "PropertiesChanged";
const GET_ALL: &str = "GetAll";
/// Most MPRIS players tracked at once; further bus names are ignored.
const MAX_TRACKED_PLAYERS: usize = 32;
/// A Properties request unanswered this long is abandoned: its slot is freed, its serials forgotten,
/// and the player's properties re-requested if it is still owned. The bound must exceed a busy
/// player's normal reply time, or valid replies are wasted on a re-request. It still caps slots held
/// by a player that never answers.
const PENDING_PLAYER_TIMEOUT: Duration = Duration::from_secs(30);
/// Most MPRIS bus-name owners remembered at once, tracked or not. Set above the player cap so a
/// burst of hostile names cannot starve a real player out of the owner map.
const MAX_TRACKED_OWNERS: usize = 256;
/// Longest title, artist or identity kept, in characters.
const MAX_PLAYER_TEXT_CHARS: usize = 256;
/// Most artist entries joined into the bar label.
const MAX_JOINED_ARTISTS: usize = 8;
/// Reconnect schedule while the session bus is absent or lost after `start()`. The first retry
/// waits `RETRY_FLOOR`, each failure doubles it, and it never waits longer than `RETRY_CAP`. At the
/// cap an absent bus costs one reactor wake per five minutes, not a poll.
const RETRY_FLOOR: Duration = Duration::from_secs(2);
const RETRY_CAP: Duration = Duration::from_secs(300);

/// Delay before reconnect attempt `failures` (1 for the first failure). Pure so the schedule is
/// testable without a bus.
#[must_use]
pub fn retry_delay(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(16);
    RETRY_FLOOR.saturating_mul(1_u32 << shift).min(RETRY_CAP)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MprisProviderState {
    Disconnected,
    /// Match rules are queued; the provider waits for the daemon's acknowledgment before it
    /// relies on them or requests the player list.
    Subscribing,
    Started,
}

enum PendingRequest {
    ListNames,
    NameOwner {
        player: String,
    },
    Properties {
        player: String,
        interface: &'static str,
        owner: String,
    },
    Action,
}

#[derive(Default)]
struct PendingPlayer {
    player: Option<PlayerInfo>,
    identity: Option<String>,
    /// When the Properties requests were queued; a reply that never arrives must not hold the
    /// player-cap slot forever.
    since: Option<Instant>,
}

enum Incoming {
    Reply {
        serial: u32,
        is_error: bool,
        items: Vec<MessageItem>,
    },
    OwnerChanged {
        name: String,
        old_owner: String,
        new_owner: String,
    },
    PropertiesChanged {
        owner: String,
        interface: String,
        changed: PropertyChanges,
    },
}

#[derive(Default)]
struct PropertyChanges {
    identity: Option<String>,
    playback: Option<PlaybackState>,
    track_title: Option<String>,
    artist: Option<String>,
    can_play: Option<bool>,
    can_pause: Option<bool>,
    can_next: Option<bool>,
    can_previous: Option<bool>,
}

/// Event-driven MPRIS provider. Player state is published only after both root identity and Player
/// properties have been received from the owning service.
pub struct MprisProvider {
    /// `None` while the session bus is unreachable; the provider is then a no-op.
    pump: Option<BusPump>,
    /// A connection that dropped inside a reactor callback. Kept open until the next
    /// `refresh` removes its registration, so the reactor never sees a closed fd.
    dead_pump: Option<BusPump>,
    /// Quiet fd polled while the session bus is unreachable (see [`DormantWatch`]).
    dormant: DormantWatch,
    /// `start()` was requested; applied on every successful connect, and retries run only while set.
    wanted: bool,
    /// Next reconnect attempt while offline and wanted. `None` while connected or not wanted.
    retry_at: Option<Instant>,
    /// Consecutive failed connects or losses since the last successful connect.
    failures: u32,
    controller: MprisController,
    /// Live bus match rules for this connection, in registration order. Dropping a handle sends a
    /// non-blocking `RemoveMatch`; cleared by [`Self::drop_connection`] on every teardown path
    /// (stop, lost bus, failed (re)subscribe), so rules never outlive their connection here.
    matches: Vec<MatchSubscription>,
    players: BTreeMap<String, PlayerInfo>,
    owners: BTreeMap<String, String>,
    pending_players: BTreeMap<String, PendingPlayer>,
    pending: BTreeMap<u32, PendingRequest>,
    state: MprisProviderState,
    /// A selection change consumed by an internal reconcile (`on_ready`) that the next
    /// `reconcile()` caller must still observe.
    changed_pending: bool,
    /// Bumped only when player state feeding `snapshot()` actually changes. Read via [`Self::revision`].
    revision: u64,
    /// Last built snapshot and the revision it was built at. Rebuilt lazily when `revision` moves.
    snapshot_cache: RefCell<Option<(u64, Arc<MediaSnapshot>)>>,
}

impl MprisProvider {
    /// Never fails on an absent session bus: the provider starts offline. Players are discovered
    /// from `NameOwnerChanged`. Reconnects are armed only once `start()` has been requested.
    pub fn connect() -> FlameResult<Self> {
        let dormant = DormantWatch::new()?;
        let mut provider = Self {
            pump: None,
            dead_pump: None,
            dormant,
            wanted: false,
            retry_at: None,
            failures: 0,
            controller: MprisController::default(),
            matches: Vec::new(),
            players: BTreeMap::new(),
            owners: BTreeMap::new(),
            pending_players: BTreeMap::new(),
            pending: BTreeMap::new(),
            state: MprisProviderState::Disconnected,
            changed_pending: false,
            revision: 0,
            snapshot_cache: RefCell::new(None),
        };
        provider.try_connect();
        Ok(provider)
    }

    /// Subscribes now when online; otherwise the subscription is applied on connect.
    pub fn start(&mut self) -> FlameResult<()> {
        if self.state == MprisProviderState::Started {
            return Ok(());
        }
        self.wanted = true;
        if self.pump.is_none() {
            // Offline at start: the first reconnect waits one floor interval, not forever.
            self.schedule_retry();
            return Ok(());
        }
        // A failed subscribe must not strand the provider online-but-unsubscribed with no
        // retry armed (`retry_if_due`/`next_retry_in` both require `pump.is_none()`): tear
        // the connection down and arm the same backoff reconnect `try_connect` uses, then
        // still surface the error to callers that treat `start()` failure as unavailable.
        match self.subscribe() {
            Ok(()) => Ok(()),
            Err(error) => {
                eprintln!("flamewm: MPRIS subscribe failed: {error}");
                self.drop_connection();
                self.schedule_retry();
                Err(error)
            }
        }
    }

    pub fn stop(&mut self) {
        self.wanted = false;
        self.retry_at = None;
        self.failures = 0;
        self.drop_connection();
        self.dead_pump = None;
    }

    /// Arms the next reconnect after a failed connect or a lost bus. Only while `start()` is in
    /// effect; an unwanted provider stays quiet.
    fn schedule_retry(&mut self) {
        self.failures = self.failures.saturating_add(1);
        self.retry_at = self
            .wanted
            .then(|| Instant::now() + retry_delay(self.failures));
    }

    fn subscribe(&mut self) -> FlameResult<()> {
        if !self.matches.is_empty() {
            // Already requested on this connection; re-adding would drop (unregister) the live
            // rules first and open a signal gap.
            return Ok(());
        }
        let Some(pump) = self.pump.as_ref() else {
            return Err(FlameError::unavailable("MPRIS session bus unavailable"));
        };
        // `add_match` only queues each rule; `poll_subscription` waits for both acknowledgments
        // before sending `ListNames`, so no matching signal is missed. Handles are collected
        // locally: on a synchronous send failure they drop here (non-blocking `RemoveMatch`)
        // instead of leaking a partial subscription.
        let matches = vec![
            pump.add_match(
                "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0namespace='org.mpris.MediaPlayer2'",
            )?,
            pump.add_match(
                "type='signal',interface='org.freedesktop.DBus.Properties',path='/org/mpris/MediaPlayer2',member='PropertiesChanged'",
            )?,
        ];
        self.matches = matches;
        self.state = MprisProviderState::Subscribing;
        Ok(())
    }

    /// Advances the asynchronous match registration. `ListNames` is queued exactly once, only
    /// after both rules are acknowledged; an error or timeout tears the connection down and arms
    /// the ordinary backoff retry. Never blocks.
    fn poll_subscription(&mut self) {
        let now = Instant::now();
        let (ready, failure) = {
            let Some(pump) = self.pump.as_ref() else {
                return;
            };
            pump.poll_match_calls(now);
            let mut ready = !self.matches.is_empty();
            let mut failure = None;
            for subscription in &self.matches {
                match subscription.poll(now) {
                    MatchCallOutcome::Pending => ready = false,
                    MatchCallOutcome::Ready => {}
                    MatchCallOutcome::Failed(error) => failure = Some(error),
                    MatchCallOutcome::Expired => {
                        failure = Some("match call timed out".to_owned());
                    }
                }
            }
            (ready, failure)
        };
        if let Some(error) = failure {
            eprintln!("flamewm: MPRIS subscribe failed: {error}");
            self.drop_connection();
            self.schedule_retry();
            return;
        }
        if ready && self.state != MprisProviderState::Started {
            if let Err(error) = self.queue_list_names() {
                eprintln!("flamewm: MPRIS list-names failed: {error}");
                self.drop_connection();
                self.schedule_retry();
                return;
            }
            self.state = MprisProviderState::Started;
            // Only a successful subscribe ends the failure streak. Resetting on bus connect
            // alone would cap a repeatedly failing subscribe at the 2s floor forever.
            self.failures = 0;
        }
    }

    fn try_connect(&mut self) {
        self.dead_pump = None;
        self.retry_at = None;
        match BusPump::connect(BusKind::Session) {
            Ok(pump) => {
                self.pump = Some(pump);
                if !self.wanted {
                    self.failures = 0;
                }
                if self.wanted {
                    if let Err(error) = self.subscribe() {
                        eprintln!("flamewm: MPRIS subscribe failed: {error}");
                        self.drop_connection();
                        self.schedule_retry();
                        return;
                    }
                    self.changed_pending = true;
                }
            }
            Err(error) => {
                eprintln!("flamewm: MPRIS session bus unavailable: {error}");
                self.schedule_retry();
            }
        }
    }

    /// Reconnects when the armed retry is due and the bus is still absent. Returns whether a
    /// connection now exists, so the caller re-registers the reactor watch on the new fd.
    pub fn retry_if_due(&mut self, now: Instant) -> bool {
        let due = self.pump.is_none() && self.wanted && self.retry_at.is_some_and(|at| now >= at);
        if due {
            self.try_connect();
        }
        self.pump.is_some()
    }

    /// Tears down the live connection and player state; keeps `wanted` for the next connect.
    fn drop_connection(&mut self) {
        self.dead_pump = self.pump.take();
        // Handles drop here (not via `remove()`): teardown/owner-loss paths must not block on a
        // reply, possibly from a lost bus. Each drop sends a best-effort non-blocking
        // `RemoveMatch`; if the connection is dead the daemon discards the rules anyway.
        self.matches.clear();
        self.state = MprisProviderState::Disconnected;
        self.pending.clear();
        self.pending_players.clear();
        self.owners.clear();
        let players = self.players.keys().cloned().collect::<Vec<_>>();
        for player in players {
            if self.controller.player_vanished(&player) {
                self.bump();
            }
        }
        self.players.clear();
        self.changed_pending = true;
    }

    /// Time until the next reconnect attempt, pending match-call expiry, or player-slot expiry
    /// (a Properties request unanswered for [`PENDING_PLAYER_TIMEOUT`]). `None` when none is armed:
    /// connected with nothing pending, or `start()` was never requested. The WM arms this as a
    /// reactor wake and calls [`Self::reconcile`] when it fires, which sweeps the expired slots.
    #[must_use]
    pub fn next_retry_in(&self, now: Instant) -> Option<Duration> {
        let Some(pump) = self.pump.as_ref() else {
            return self.retry_at.map(|at| at.saturating_duration_since(now));
        };
        let slot_expiry = self
            .pending_players
            .values()
            .filter_map(|pending| pending.since)
            .min()
            .map(|since| since + PENDING_PLAYER_TIMEOUT);
        pump.next_match_deadline()
            .into_iter()
            .chain(slot_expiry)
            .min()
            .map(|at| at.saturating_duration_since(now))
    }

    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.pump.is_some()
    }

    #[must_use]
    pub const fn state(&self) -> MprisProviderState {
        self.state
    }

    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.dormant.watch(self.pump.as_ref())
    }

    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.controller.generation()
    }

    /// Monotonic counter of player-state changes. Callers that already hold a snapshot at revision
    /// `r` can skip `snapshot()` work while this still returns `r`.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub fn snapshot(&self) -> MediaSnapshot {
        (*self.shared_snapshot()).clone()
    }

    /// The snapshot as a shared handle. The same `Arc` is returned until [`Self::revision`] changes.
    #[must_use]
    pub fn shared_snapshot(&self) -> Arc<MediaSnapshot> {
        let mut cache = self.snapshot_cache.borrow_mut();
        if let Some((cached_revision, snapshot)) = cache.as_ref()
            && *cached_revision == self.revision
        {
            return Arc::clone(snapshot);
        }
        let snapshot = Arc::new(self.controller.snapshot());
        *cache = Some((self.revision, Arc::clone(&snapshot)));
        snapshot
    }

    /// Records a change to snapshot-visible player state.
    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Runs the controller's deterministic active-player pick; bumps the revision when it moved.
    fn reconcile_controller(&mut self) -> bool {
        let changed = self.controller.reconcile();
        if changed {
            self.bump();
        }
        changed
    }

    /// Reconcile a coalesced property update using the core controller's deterministic active-player
    /// policy. The native event has already supplied the player values.
    pub fn reconcile(&mut self) -> bool {
        // Advance pending match acknowledgments first: an expired or rejected registration
        // tears the connection down and arms the retry that `retry_if_due` below may run.
        self.poll_subscription();
        // Expire Properties slots whose replies never came, so they stop counting against the cap.
        self.expire_pending_players(Instant::now());
        // `retry_if_due` has no WM caller: the runtime only arms the
        // `next_retry_in` wake and calls this every turn, so an armed offline
        // retry would otherwise never run (and the past-deadline wake would
        // spin at a zero timeout). Time-gated, so this is a no-op until due;
        // a successful reconnect sets `changed_pending` via `try_connect`.
        self.retry_if_due(Instant::now());
        let changed = self.reconcile_controller();
        changed | std::mem::take(&mut self.changed_pending)
    }

    /// Frees Properties slots whose replies never came. The slot's serials are forgotten too, so a
    /// late reply cannot fill a newer slot with stale data. A player still owned is re-requested
    /// at once: the expired slot used to be dropped, and a reply that arrived after expiry was then
    /// ignored with nothing asking again, leaving the player hidden until its next PropertiesChanged.
    fn expire_pending_players(&mut self, now: Instant) {
        let expired: Vec<String> = self
            .pending_players
            .iter()
            .filter(|(_, pending)| {
                pending
                    .since
                    .is_some_and(|since| now.duration_since(since) >= PENDING_PLAYER_TIMEOUT)
            })
            .map(|(player, _)| player.clone())
            .collect();
        for player in expired {
            self.pending_players.remove(&player);
            self.pending.retain(|_, request| {
                !matches!(
                    request,
                    PendingRequest::Properties { player: requested, .. } if *requested == player
                )
            });
            if self.owners.contains_key(&player)
                && let Err(error) = self.refresh_player(player)
            {
                eprintln!("flamewm: MPRIS re-request after timeout failed: {error}");
            }
        }
    }

    /// Records `owner` for a tracked name and requests its properties. A different owner replaces
    /// the previous process, so the old metadata is dropped now. Otherwise it stays visible until the
    /// new owner answers, and forever when that answer is an error.
    fn track_owner(&mut self, name: String, owner: String) -> FlameResult<()> {
        if !self.may_track_owner(&name) {
            return Ok(());
        }
        if self.owners.get(&name) != Some(&owner) {
            self.remove_player(&name);
        }
        self.owners.insert(name.clone(), owner);
        self.refresh_player(name)
    }

    /// Queue a player command after validating its generation and advertised capability.
    pub fn perform_action(
        &mut self,
        action: SystemAction,
        snapshot: &MediaSnapshot,
    ) -> FlameResult<()> {
        if self.pump.is_none() {
            return Err(FlameError::unavailable("MPRIS session bus unavailable"));
        }
        if snapshot.generation != self.controller.generation() {
            return Err(FlameError::stale("stale MPRIS generation"));
        }
        let (intent, member) = match action {
            SystemAction::Play { bus_name } => (MediaIntent::Play { bus_name }, "Play"),
            SystemAction::Pause { bus_name } => (MediaIntent::Pause { bus_name }, "Pause"),
            SystemAction::PlayPause { bus_name } => {
                (MediaIntent::PlayPause { bus_name }, "PlayPause")
            }
            SystemAction::Next { bus_name } => (MediaIntent::Next { bus_name }, "Next"),
            SystemAction::Previous { bus_name } => (MediaIntent::Previous { bus_name }, "Previous"),
            _ => {
                return Err(FlameError::unsupported(
                    "system action is not an MPRIS action",
                ));
            }
        };
        let intent = self.controller.request(intent, snapshot.generation)?;
        let bus_name = match intent {
            MediaIntent::Play { bus_name }
            | MediaIntent::Pause { bus_name }
            | MediaIntent::PlayPause { bus_name }
            | MediaIntent::Next { bus_name }
            | MediaIntent::Previous { bus_name } => bus_name,
        };
        let message =
            Message::new_method_call(&bus_name, MPRIS_ROOT, MPRIS_PLAYER_INTERFACE, member)
                .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?;
        self.queue(message, PendingRequest::Action)
    }

    pub fn on_ready(&mut self) -> FlameResult<usize> {
        let Some(pump) = self.pump.as_ref() else {
            // Offline: nothing to read, but keep the coalesced-state contract for `reconcile()`.
            let reconciled = self.reconcile_controller();
            self.changed_pending |= reconciled;
            return Ok(0);
        };
        let mut incoming = Vec::new();
        let mut parse_error = None;
        let owners = &self.owners;
        let read = pump.on_ready(|message| {
            if let Some(event) = parse_message(message, owners) {
                match event {
                    Ok(event) => incoming.push(event),
                    Err(error) => parse_error = Some(error),
                }
                return MessageDisposition::Handled;
            }
            MessageDisposition::Unhandled
        });
        let count = match read {
            Ok(count) => count,
            Err(error) => {
                // A lost bus degrades to the offline state; no timer or polling is armed.
                eprintln!("flamewm: MPRIS session bus lost: {error}");
                self.drop_connection();
                self.schedule_retry();
                return Ok(0);
            }
        };
        // A malformed message from a third-party player is that player's fault: an `Err` here is
        // session-fatal upstream, so it is logged and dropped and the other events still apply.
        if let Some(error) = parse_error {
            eprintln!("flamewm: MPRIS message failed to parse; dropped: {error}");
        }
        for event in incoming {
            if let Err(error) = self.apply(event) {
                eprintln!("flamewm: MPRIS event dropped: {error}");
            }
        }
        self.poll_subscription();
        let reconciled = self.reconcile_controller();
        self.changed_pending |= reconciled;
        Ok(count)
    }

    fn queue_list_names(&mut self) -> FlameResult<()> {
        let message =
            Message::new_method_call(DBUS_SERVICE, DBUS_ROOT, DBUS_INTERFACE, "ListNames")
                .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?;
        self.queue(message, PendingRequest::ListNames)
    }

    fn queue_name_owner(&mut self, player: String) -> FlameResult<()> {
        let message =
            Message::new_method_call(DBUS_SERVICE, DBUS_ROOT, DBUS_INTERFACE, "GetNameOwner")
                .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
                .append1(player.clone());
        self.queue(message, PendingRequest::NameOwner { player })
    }

    fn queue_properties(&mut self, player: String, interface: &'static str) -> FlameResult<()> {
        let Some(owner) = self.owners.get(&player).cloned() else {
            return Ok(());
        };
        let message = Message::new_method_call(&player, MPRIS_ROOT, PROPERTIES_INTERFACE, GET_ALL)
            .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
            .append1(interface.to_owned());
        self.queue(
            message,
            PendingRequest::Properties {
                player,
                interface,
                owner,
            },
        )
    }

    fn refresh_player(&mut self, player: String) -> FlameResult<()> {
        if !self.owners.contains_key(&player) {
            return Ok(());
        }
        // A client that opens many MPRIS names is capped; extra names are ignored, not queued.
        let is_new =
            !self.players.contains_key(&player) && !self.pending_players.contains_key(&player);
        if is_new && self.players.len() + self.pending_players.len() >= MAX_TRACKED_PLAYERS {
            return Ok(());
        }
        self.pending_players.insert(
            player.clone(),
            PendingPlayer {
                since: Some(Instant::now()),
                ..PendingPlayer::default()
            },
        );
        let queued = self
            .queue_properties(player.clone(), MPRIS_ROOT_INTERFACE)
            .and_then(|()| self.queue_properties(player.clone(), MPRIS_PLAYER_INTERFACE));
        // A refused send leaves no request to answer the slot, which would count against the cap forever.
        if queued.is_err() {
            self.pending_players.remove(&player);
        }
        queued
    }

    fn queue(&mut self, message: Message, request: PendingRequest) -> FlameResult<()> {
        let Some(pump) = self.pump.as_mut() else {
            return Err(FlameError::unavailable("MPRIS session bus unavailable"));
        };
        let serial = pump.send(message)?;
        self.pending.insert(serial, request);
        Ok(())
    }

    fn apply(&mut self, incoming: Incoming) -> FlameResult<()> {
        match incoming {
            Incoming::Reply {
                serial,
                is_error,
                items,
            } => self.apply_reply(serial, is_error, items),
            Incoming::OwnerChanged {
                name,
                old_owner,
                new_owner,
            } => self.apply_owner_changed(name, old_owner, new_owner),
            Incoming::PropertiesChanged {
                owner,
                interface,
                changed,
            } => self.apply_properties_changed(owner, interface, changed),
        }
    }

    fn apply_reply(
        &mut self,
        serial: u32,
        is_error: bool,
        items: Vec<MessageItem>,
    ) -> FlameResult<()> {
        let Some(request) = self.pending.remove(&serial) else {
            return Ok(());
        };
        if is_error {
            match request {
                PendingRequest::ListNames => return Ok(()),
                PendingRequest::NameOwner { player } => {
                    self.remove_player(&player);
                    return Ok(());
                }
                PendingRequest::Properties { player, owner, .. } => {
                    // Only the owner this request was sent to may free the slot. A late error from a
                    // replaced owner must not drop the slot the new owner's requests are filling.
                    if self.owners.get(&player) == Some(&owner) {
                        self.pending_players.remove(&player);
                    }
                    return Ok(());
                }
                PendingRequest::Action => return Ok(()),
            }
        }
        match request {
            PendingRequest::Action => Ok(()),
            PendingRequest::ListNames => {
                // Only `org.mpris.MediaPlayer2.*` names remain; more than the tracked cap would be
                // refused at `refresh_player` anyway, so stop queueing owner lookups at the cap.
                for player in names_from_reply(&items)?
                    .into_iter()
                    .take(MAX_TRACKED_PLAYERS)
                {
                    self.queue_name_owner(player)?;
                }
                Ok(())
            }
            PendingRequest::NameOwner { player } => {
                let owner = one_string(&items, "MPRIS owner reply")?;
                if owner.is_empty() {
                    self.owners.remove(&player);
                    self.remove_player(&player);
                    Ok(())
                } else {
                    self.track_owner(player, owner)
                }
            }
            PendingRequest::Properties {
                player,
                interface,
                owner,
            } => {
                if self.owners.get(&player) != Some(&owner) {
                    return Ok(());
                }
                let changes = match parse_property_changes(items.first(), interface) {
                    Ok(changes) => changes,
                    Err(error) => {
                        // A malformed reply must not leave the slot counted against the player cap.
                        self.pending_players.remove(&player);
                        return Err(error);
                    }
                };
                self.apply_property_reply(player, interface, changes)
            }
        }
    }

    fn apply_owner_changed(
        &mut self,
        name: String,
        old_owner: String,
        new_owner: String,
    ) -> FlameResult<()> {
        if !name.starts_with(MPRIS_PREFIX) || old_owner == new_owner {
            return Ok(());
        }
        if new_owner.is_empty() {
            self.owners.remove(&name);
            self.pending_players.remove(&name);
            self.remove_player(&name);
        } else {
            self.track_owner(name, new_owner)?;
        }
        Ok(())
    }

    fn apply_property_reply(
        &mut self,
        player: String,
        interface: &'static str,
        changes: PropertyChanges,
    ) -> FlameResult<()> {
        // A reply that arrives after its pending slot expired is stale, not malformed.
        let Some(pending) = self.pending_players.get_mut(&player) else {
            return Ok(());
        };
        if interface == MPRIS_ROOT_INTERFACE {
            pending.identity = changes.identity;
        } else {
            let mut info = pending.player.take().unwrap_or_else(|| PlayerInfo {
                bus_name: player.clone(),
                identity: String::new(),
                track_title: String::new(),
                artist: String::new(),
                playback: PlaybackState::Unavailable,
                can_play: false,
                can_pause: false,
                can_next: false,
                can_previous: false,
            });
            apply_changes(&mut info, changes);
            pending.player = Some(info);
        }
        if pending.identity.is_none() || pending.player.is_none() {
            return Ok(());
        }
        let identity = pending.identity.take().unwrap_or_default();
        let Some(mut info) = pending.player.take() else {
            return Ok(());
        };
        info.identity = identity;
        self.pending_players.remove(&player);
        if self.players.contains_key(&player) {
            // Identical values change nothing; skipping keeps the controller from re-reconciling.
            if self.players.get(&player) == Some(&info) {
                return Ok(());
            }
            self.players.insert(player.clone(), info.clone());
            let generation = self.controller.generation();
            if self.controller.properties_changed(info, generation) {
                self.bump();
            }
        } else {
            self.players.insert(player, info.clone());
            self.controller.player_appeared(info);
            self.bump();
        }
        Ok(())
    }

    fn apply_properties_changed(
        &mut self,
        owner: String,
        interface: String,
        changes: PropertyChanges,
    ) -> FlameResult<()> {
        let Some(player) = self
            .owners
            .iter()
            .find_map(|(player, mapped_owner)| (mapped_owner == &owner).then_some(player.clone()))
        else {
            return Ok(());
        };
        let Some(info) = self.players.get_mut(&player) else {
            return Ok(());
        };
        let before = info.clone();
        if interface == MPRIS_ROOT_INTERFACE {
            if let Some(identity) = changes.identity {
                info.identity = identity;
            }
        } else if interface == MPRIS_PLAYER_INTERFACE {
            apply_changes(info, changes);
        } else {
            return Ok(());
        }
        if *info == before {
            return Ok(());
        }
        let generation = self.controller.generation();
        if self.controller.properties_changed(info.clone(), generation) {
            self.bump();
        }
        Ok(())
    }

    /// Owner entries are bounded separately from players: a client holding many MPRIS-named
    /// bus names must not grow `owners` (and the linear owner scans per signal) without limit.
    fn may_track_owner(&self, name: &str) -> bool {
        self.owners.contains_key(name) || self.owners.len() < MAX_TRACKED_OWNERS
    }

    fn remove_player(&mut self, player: &str) {
        self.players.remove(player);
        self.pending_players.remove(player);
        if self.controller.player_vanished(player) {
            self.bump();
        }
    }
}

fn parse_message(
    message: &Message,
    owners: &BTreeMap<String, String>,
) -> Option<Result<Incoming, FlameError>> {
    if message.msg_type() == MessageType::MethodReturn || message.msg_type() == MessageType::Error {
        return message.get_reply_serial().map(|serial| {
            Ok(Incoming::Reply {
                serial,
                is_error: message.msg_type() == MessageType::Error,
                items: message.get_items(),
            })
        });
    }
    if message.msg_type() != MessageType::Signal {
        return None;
    }
    let interface = message.interface();
    let member = message.member();
    let path = message.path();
    // Only the bus daemon may report a player leaving; a peer can unicast the same header and
    // drop the player list on demand.
    if flamewm_dbus_reactor::sent_by_bus_daemon(message)
        && interface.as_deref() == Some(DBUS_INTERFACE)
        && member.as_deref() == Some(NAME_OWNER_CHANGED)
        && path.as_deref() == Some(DBUS_ROOT)
    {
        return Some(parse_owner_changed(message.get_items()));
    }
    if interface.as_deref() == Some(PROPERTIES_INTERFACE)
        && member.as_deref() == Some(PROPERTIES_CHANGED)
        && path.as_deref() == Some(MPRIS_ROOT)
    {
        let owner = message.sender().map(|value| value.to_string())?;
        if !owners.values().any(|mapped_owner| mapped_owner == &owner) {
            return None;
        }
        return Some(parse_properties_changed(message.get_items(), owner));
    }
    None
}

fn parse_owner_changed(items: Vec<MessageItem>) -> Result<Incoming, FlameError> {
    if items.len() != 3 {
        return Err(FlameError::invalid(
            "MPRIS owner event has invalid arguments",
        ));
    }
    Ok(Incoming::OwnerChanged {
        name: item_string(&items[0], "owner event name")?,
        old_owner: item_string(&items[1], "owner event old owner")?,
        new_owner: item_string(&items[2], "owner event new owner")?,
    })
}

fn parse_properties_changed(
    items: Vec<MessageItem>,
    owner: String,
) -> Result<Incoming, FlameError> {
    if items.len() < 2 {
        return Err(FlameError::invalid(
            "MPRIS property event has invalid arguments",
        ));
    }
    let interface = item_string(&items[0], "MPRIS property interface")?;
    let changed = parse_property_changes(Some(&items[1]), interface.as_str())?;
    Ok(Incoming::PropertiesChanged {
        owner,
        interface,
        changed,
    })
}

fn names_from_reply(items: &[MessageItem]) -> FlameResult<Vec<String>> {
    let Some(MessageItem::Array(names)) = items.first() else {
        return Err(FlameError::invalid("MPRIS ListNames reply is not an array"));
    };
    names
        .iter()
        .map(|name| item_string(name, "MPRIS bus name"))
        .filter(|name| {
            name.as_ref()
                .map_or(true, |name| name.starts_with(MPRIS_PREFIX))
        })
        .collect()
}

fn parse_property_changes(
    item: Option<&MessageItem>,
    interface: &str,
) -> FlameResult<PropertyChanges> {
    let Some(MessageItem::Dict(dict)) = item else {
        return Err(FlameError::invalid("MPRIS properties are not a dictionary"));
    };
    let mut changes = PropertyChanges::default();
    for (key, value) in dict.clone().into_vec() {
        let key = item_string(&key, "MPRIS property name")?;
        let value = unwrap_variant(value);
        match (interface, key.as_str()) {
            (MPRIS_ROOT_INTERFACE, "Identity") => {
                changes.identity = Some(clip_text(item_text(&value, "MPRIS identity")?));
            }
            (MPRIS_PLAYER_INTERFACE, "PlaybackStatus") => {
                changes.playback = Some(
                    match item_string(&value, "MPRIS playback status")?.as_str() {
                        "Playing" => PlaybackState::Playing,
                        "Paused" => PlaybackState::Paused,
                        "Stopped" => PlaybackState::Stopped,
                        _ => PlaybackState::Unavailable,
                    },
                );
            }
            (MPRIS_PLAYER_INTERFACE, "CanPlay") => {
                changes.can_play = Some(item_bool(&value, "MPRIS CanPlay")?);
            }
            (MPRIS_PLAYER_INTERFACE, "CanPause") => {
                changes.can_pause = Some(item_bool(&value, "MPRIS CanPause")?);
            }
            (MPRIS_PLAYER_INTERFACE, "CanGoNext") => {
                changes.can_next = Some(item_bool(&value, "MPRIS CanGoNext")?);
            }
            (MPRIS_PLAYER_INTERFACE, "CanGoPrevious") => {
                changes.can_previous = Some(item_bool(&value, "MPRIS CanGoPrevious")?);
            }
            (MPRIS_PLAYER_INTERFACE, "Metadata") => parse_metadata(&value, &mut changes)?,
            _ => {}
        }
    }
    Ok(changes)
}

fn parse_metadata(item: &MessageItem, changes: &mut PropertyChanges) -> FlameResult<()> {
    let MessageItem::Dict(dict) = item else {
        return Err(FlameError::invalid("MPRIS metadata is not a dictionary"));
    };
    // `Metadata` is a complete replacement map: a key it omits means "no value", not "unchanged",
    // so both fields are always set and an absent title or artist clears the previous one.
    let mut title = String::new();
    let mut artist = String::new();
    for (key, value) in dict.iter() {
        let key = item_text(key, "MPRIS metadata key")?;
        let value = variant_ref(value);
        match key {
            "xesam:title" => title = clip_text(item_text(value, "MPRIS title")?),
            "xesam:artist" => artist = artists(value)?,
            _ => {}
        }
    }
    changes.track_title = Some(title);
    changes.artist = Some(artist);
    Ok(())
}

fn artists(item: &MessageItem) -> FlameResult<String> {
    // Some players send a single artist as a plain string. The C reference (`updateString`) and the
    // Lingmo MPRIS applet accept it, so it is shown instead of rejecting the whole player.
    if let MessageItem::Str(artist) = item {
        return Ok(clip_text(artist));
    }
    let MessageItem::Array(values) = item else {
        return Err(FlameError::invalid("MPRIS artist metadata is not an array"));
    };
    let mut joined = String::new();
    let mut used = 0;
    let mut first = true;
    for value in values.iter().take(MAX_JOINED_ARTISTS) {
        let artist = item_text(value, "MPRIS artist value")?;
        if !first {
            push_clipped(&mut joined, ", ", &mut used);
        }
        first = false;
        push_clipped(&mut joined, artist, &mut used);
        if used >= MAX_PLAYER_TEXT_CHARS {
            break;
        }
    }
    Ok(joined)
}

/// Appends at most the characters still free in the bar label.
fn push_clipped(out: &mut String, text: &str, used: &mut usize) {
    for ch in text.chars() {
        if *used >= MAX_PLAYER_TEXT_CHARS {
            break;
        }
        out.push(ch);
        *used += 1;
    }
}

fn item_text<'a>(item: &'a MessageItem, context: &str) -> FlameResult<&'a str> {
    match item {
        MessageItem::Str(value) => Ok(value.as_str()),
        _ => Err(FlameError::invalid(context)),
    }
}

fn variant_ref(item: &MessageItem) -> &MessageItem {
    match item {
        MessageItem::Variant(value) => variant_ref(value),
        item => item,
    }
}

/// Player text (title, artist, identity) is shown in a bar, so it is cut at parse time.
fn clip_text(text: &str) -> String {
    match text.char_indices().nth(MAX_PLAYER_TEXT_CHARS) {
        Some((end, _)) => text[..end].to_owned(),
        None => text.to_owned(),
    }
}

fn apply_changes(info: &mut PlayerInfo, changes: PropertyChanges) {
    info.playback = changes.playback.unwrap_or(info.playback);
    if let Some(value) = changes.track_title {
        info.track_title = value;
    }
    if let Some(value) = changes.artist {
        info.artist = value;
    }
    info.can_play = changes.can_play.unwrap_or(info.can_play);
    info.can_pause = changes.can_pause.unwrap_or(info.can_pause);
    info.can_next = changes.can_next.unwrap_or(info.can_next);
    info.can_previous = changes.can_previous.unwrap_or(info.can_previous);
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::ports::FdEvents;

    /// A `NameOwnerChanged` the bus daemon itself sent: the only sender the provider trusts.
    fn owner_changed_signal(path: &str, interface: &str, member: &str) -> Message {
        let mut signal = Message::new_signal(path, interface, member).expect("valid signal header");
        signal.append_items(&[
            MessageItem::Str("org.mpris.MediaPlayer2.test".to_owned()),
            MessageItem::Str(String::new()),
            MessageItem::Str(":1.42".to_owned()),
        ]);
        signal.set_sender(Some(
            dbus::strings::BusName::new(DBUS_SERVICE).expect("valid bus name"),
        ));
        signal
    }

    fn stage_player(provider: &mut MprisProvider, serial: u32, bus: &str, playback: &str) {
        let owner = format!(":1.{serial}");
        provider.owners.insert(bus.to_owned(), owner.clone());
        provider
            .pending_players
            .insert(bus.to_owned(), PendingPlayer::default());
        let reply = |interface: &'static str, entry: (&str, MessageItem)| {
            let (key, value) = entry;
            let dict = MessageItem::new_dict(vec![(
                MessageItem::Str(key.to_owned()),
                MessageItem::Variant(Box::new(value)),
            )])
            .expect("valid property dict");
            (interface, dict)
        };
        let replies = [
            reply(
                MPRIS_ROOT_INTERFACE,
                ("Identity", MessageItem::Str(bus.to_owned())),
            ),
            reply(
                MPRIS_PLAYER_INTERFACE,
                ("PlaybackStatus", MessageItem::Str(playback.to_owned())),
            ),
        ];
        for (offset, (interface, dict)) in replies.into_iter().enumerate() {
            let serial = serial * 10 + offset as u32;
            provider.pending.insert(
                serial,
                PendingRequest::Properties {
                    player: bus.to_owned(),
                    interface,
                    owner: owner.clone(),
                },
            );
            provider
                .apply(Incoming::Reply {
                    serial,
                    is_error: false,
                    items: vec![dict],
                })
                .expect("property reply applies");
        }
    }

    #[test]
    fn change_made_inside_on_ready_is_reported_by_next_reconcile_once() {
        // Real session bus is required for the pump; no message is sent by this test.
        let mut provider = MprisProvider::connect().expect("session bus for MPRIS pump");
        stage_player(&mut provider, 1, "org.mpris.MediaPlayer2.paused", "Paused");
        stage_player(
            &mut provider,
            2,
            "org.mpris.MediaPlayer2.playing",
            "Playing",
        );

        // Aggregate sequence: provider.on_ready() then provider.reconcile().
        provider.on_ready().expect("on_ready");
        assert!(
            provider.reconcile(),
            "selection change produced inside on_ready must be reported"
        );
        assert!(
            !provider.reconcile(),
            "change must be reported exactly once"
        );

        let snapshot = provider.snapshot();
        assert_eq!(
            snapshot.availability,
            flamewm_api::system::ServiceAvailability::Available
        );
        assert_eq!(snapshot.playback, PlaybackState::Playing);
        assert_eq!(snapshot.active_bus_name, "org.mpris.MediaPlayer2.playing");
        assert_ne!(snapshot.generation, 0);
    }

    #[test]
    fn absent_session_bus_arms_no_reactor_timer() {
        let provider = offline_provider_for_test();
        assert!(!provider.is_connected());
        assert_eq!(provider.players.len(), 0);
        assert_eq!(provider.next_retry_in(Instant::now()), None);
    }

    #[test]
    fn stale_properties_error_from_replaced_owner_keeps_new_owner_slot() {
        let mut provider = offline_provider_for_test();
        let bus = "org.mpris.MediaPlayer2.restarted";
        provider.owners.insert(bus.to_owned(), ":1.2".to_owned());
        provider.pending_players.insert(
            bus.to_owned(),
            PendingPlayer {
                since: Some(Instant::now()),
                ..PendingPlayer::default()
            },
        );
        provider.pending.insert(
            7,
            PendingRequest::Properties {
                player: bus.to_owned(),
                interface: MPRIS_ROOT_INTERFACE,
                owner: ":1.1".to_owned(),
            },
        );
        provider
            .apply(Incoming::Reply {
                serial: 7,
                is_error: true,
                items: Vec::new(),
            })
            .expect("error reply applies");
        assert!(
            !provider.pending.contains_key(&7),
            "the answered serial must be forgotten"
        );
        assert!(
            provider.pending_players.contains_key(bus),
            "the replaced owner's error must not free the new owner's slot"
        );
    }

    #[test]
    fn properties_error_from_current_owner_frees_its_slot() {
        let mut provider = offline_provider_for_test();
        let bus = "org.mpris.MediaPlayer2.current";
        provider.owners.insert(bus.to_owned(), ":1.3".to_owned());
        provider
            .pending_players
            .insert(bus.to_owned(), PendingPlayer::default());
        provider.pending.insert(
            8,
            PendingRequest::Properties {
                player: bus.to_owned(),
                interface: MPRIS_PLAYER_INTERFACE,
                owner: ":1.3".to_owned(),
            },
        );
        provider
            .apply(Incoming::Reply {
                serial: 8,
                is_error: true,
                items: Vec::new(),
            })
            .expect("error reply applies");
        assert!(!provider.pending_players.contains_key(bus));
    }

    const OFFLINE_CHILD_ENV: &str = "FLAMEWM_MPRIS_ABSENT_BUS_CHILD";

    /// Builds an offline provider without touching the environment of other tests.
    fn offline_provider_for_test() -> MprisProvider {
        let dormant = DormantWatch::new().expect("socketpair");
        MprisProvider {
            pump: None,
            dead_pump: None,
            dormant,
            wanted: false,
            retry_at: None,
            failures: 0,
            controller: MprisController::default(),
            matches: Vec::new(),
            players: BTreeMap::new(),
            owners: BTreeMap::new(),
            pending_players: BTreeMap::new(),
            pending: BTreeMap::new(),
            state: MprisProviderState::Disconnected,
            changed_pending: false,
            revision: 0,
            snapshot_cache: RefCell::new(None),
        }
    }

    #[test]
    fn retry_schedule_doubles_from_floor_and_stops_at_cap() {
        assert_eq!(retry_delay(1), RETRY_FLOOR);
        assert_eq!(retry_delay(2), RETRY_FLOOR * 2);
        assert_eq!(retry_delay(3), RETRY_FLOOR * 4);
        assert_eq!(retry_delay(9), RETRY_CAP, "2s * 2^8 exceeds the 300s cap");
        assert_eq!(retry_delay(u32::MAX), RETRY_CAP, "no overflow at any count");
        assert_eq!(retry_delay(0), RETRY_FLOOR, "zero failures is the floor");
    }

    #[test]
    fn unwanted_offline_provider_arms_no_retry() {
        let mut provider = offline_provider_for_test();
        provider.schedule_retry();
        assert_eq!(provider.next_retry_in(Instant::now()), None);
        assert!(!provider.retry_if_due(Instant::now() + RETRY_CAP));
    }

    #[test]
    fn wanted_offline_provider_retries_after_backoff_not_before() {
        let mut provider = offline_provider_for_test();
        provider.wanted = true;
        provider.schedule_retry();
        let now = Instant::now();
        let wait = provider
            .next_retry_in(now)
            .expect("wanted and offline must arm a reconnect");
        assert!(wait <= RETRY_FLOOR && wait > Duration::ZERO);
        assert!(
            !provider.retry_if_due(now),
            "a retry before its deadline must not attempt a connect"
        );
        assert_eq!(provider.failures, 1);
        assert!(provider.next_retry_in(now).is_some(), "still armed");
    }

    #[test]
    fn absent_session_bus_starts_offline_without_error() {
        if std::env::var_os(OFFLINE_CHILD_ENV).is_some() {
            let mut provider =
                MprisProvider::connect().expect("absent session bus must not fail connect");
            assert!(!provider.is_connected());
            assert_eq!(provider.state(), MprisProviderState::Disconnected);
            assert!(provider.next_retry_in(Instant::now()).is_none());
            let watch = provider.watch();
            assert!(watch.fd >= 0, "reactor registration needs a real fd");
            assert_eq!(watch.events, FdEvents::READABLE);
            provider.start().expect("start is deferred while offline");
            assert_eq!(provider.state(), MprisProviderState::Disconnected);
            assert_eq!(provider.on_ready().expect("offline on_ready is a no-op"), 0);
            assert!(!provider.reconcile(), "no snapshot change while offline");
            let snapshot = provider.snapshot();
            let error = provider
                .perform_action(
                    SystemAction::PlayPause {
                        bus_name: "x".into(),
                    },
                    &snapshot,
                )
                .expect_err("actions must not silently succeed offline");
            assert_eq!(error.code, ErrorCode::Unavailable);
            provider.stop();
            return;
        }
        let exe = std::env::current_exe().expect("test binary path");
        let status = std::process::Command::new(exe)
            .args([
                "--exact",
                "mpris::tests::absent_session_bus_starts_offline_without_error",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(OFFLINE_CHILD_ENV, "1")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent/flamewm-test-bus",
            )
            .status()
            .expect("spawn offline child");
        assert!(status.success(), "offline child failed: {status}");
    }

    #[test]
    fn owner_change_requires_exact_signal_header() {
        let owners = BTreeMap::new();
        let incoming = parse_message(
            &owner_changed_signal(DBUS_ROOT, DBUS_INTERFACE, NAME_OWNER_CHANGED),
            &owners,
        );
        assert!(matches!(
            incoming,
            Some(Ok(Incoming::OwnerChanged { name, new_owner, .. }))
                if name == "org.mpris.MediaPlayer2.test" && new_owner == ":1.42"
        ));

        for (path, interface, member) in [
            ("/wrong", DBUS_INTERFACE, NAME_OWNER_CHANGED),
            (DBUS_ROOT, "org.example.Other", NAME_OWNER_CHANGED),
            (DBUS_ROOT, DBUS_INTERFACE, "Other"),
        ] {
            assert!(
                parse_message(&owner_changed_signal(path, interface, member), &owners).is_none()
            );
        }

        // The same body addressed to this connection by a peer carries that peer's sender, so it
        // must not drop a player.
        let mut spoof = owner_changed_signal(DBUS_ROOT, DBUS_INTERFACE, NAME_OWNER_CHANGED);
        spoof.set_sender(Some(
            dbus::strings::BusName::new(":1.99").expect("valid bus name"),
        ));
        assert!(parse_message(&spoof, &owners).is_none());
    }

    #[test]
    fn metadata_replacement_clears_title_and_artist_it_omits() {
        let mut info = PlayerInfo {
            bus_name: "org.mpris.MediaPlayer2.a".to_owned(),
            identity: "a".to_owned(),
            track_title: "Old title".to_owned(),
            artist: "Old artist".to_owned(),
            playback: PlaybackState::Playing,
            can_play: true,
            can_pause: true,
            can_next: true,
            can_previous: true,
        };
        let without_text = MessageItem::new_dict(vec![(
            MessageItem::Str("mpris:trackid".to_owned()),
            MessageItem::Variant(Box::new(MessageItem::Str("/track/2".to_owned()))),
        )])
        .expect("valid metadata dict");
        let mut changes = PropertyChanges::default();
        parse_metadata(&without_text, &mut changes).expect("metadata without text parses");
        apply_changes(&mut info, changes);
        assert_eq!(info.track_title, "");
        assert_eq!(info.artist, "");

        let with_title = MessageItem::new_dict(vec![(
            MessageItem::Str("xesam:title".to_owned()),
            MessageItem::Variant(Box::new(MessageItem::Str("New title".to_owned()))),
        )])
        .expect("valid metadata dict");
        let mut changes = PropertyChanges::default();
        parse_metadata(&with_title, &mut changes).expect("metadata with title parses");
        apply_changes(&mut info, changes);
        assert_eq!(info.track_title, "New title");
        assert_eq!(info.artist, "");
    }

    #[test]
    fn plain_string_artist_is_kept_instead_of_rejecting_the_metadata() {
        let metadata = MessageItem::new_dict(vec![(
            MessageItem::Str("xesam:artist".to_owned()),
            MessageItem::Variant(Box::new(MessageItem::Str("Solo artist".to_owned()))),
        )])
        .expect("valid metadata dict");
        let mut changes = PropertyChanges::default();
        parse_metadata(&metadata, &mut changes).expect("string artist parses");
        assert_eq!(changes.artist.as_deref(), Some("Solo artist"));
    }

    /// Opens a Properties slot for `bus`, owned by `owner`, whose two requests (serials `base` and
    /// `base + 1`) are still in flight and that was opened `age` ago.
    fn open_slot(provider: &mut MprisProvider, bus: &str, owner: &str, base: u32, age: Duration) {
        provider.owners.insert(bus.to_owned(), owner.to_owned());
        provider.pending_players.insert(
            bus.to_owned(),
            PendingPlayer {
                since: Some(Instant::now() - age),
                ..PendingPlayer::default()
            },
        );
        for (serial, interface) in [
            (base, MPRIS_ROOT_INTERFACE),
            (base + 1, MPRIS_PLAYER_INTERFACE),
        ] {
            provider.pending.insert(
                serial,
                PendingRequest::Properties {
                    player: bus.to_owned(),
                    interface,
                    owner: owner.to_owned(),
                },
            );
        }
    }

    #[test]
    fn expired_slot_forgets_its_requests_and_leaves_fresh_slots_alone() {
        let mut provider = offline_provider_for_test();
        let hung = "org.mpris.MediaPlayer2.hung";
        let busy = "org.mpris.MediaPlayer2.busy";
        open_slot(
            &mut provider,
            hung,
            ":1.1",
            11,
            PENDING_PLAYER_TIMEOUT + Duration::from_secs(1),
        );
        open_slot(&mut provider, busy, ":1.2", 21, Duration::ZERO);

        provider.expire_pending_players(Instant::now());

        assert!(
            !provider.pending_players.contains_key(hung),
            "expired slot must free the player-cap entry"
        );
        assert!(
            !provider.pending.contains_key(&11) && !provider.pending.contains_key(&12),
            "serials of the expired slot must be forgotten so late replies cannot fill a newer slot"
        );
        assert!(
            provider.pending_players.contains_key(busy),
            "a slot inside the timeout must survive"
        );
        assert!(provider.pending.contains_key(&21) && provider.pending.contains_key(&22));
    }

    #[test]
    fn player_re_requested_after_timeout_appears_and_late_reply_is_ignored() {
        let mut provider = offline_provider_for_test();
        let bus = "org.mpris.MediaPlayer2.slow";
        open_slot(
            &mut provider,
            bus,
            ":1.1",
            11,
            PENDING_PLAYER_TIMEOUT + Duration::from_secs(1),
        );
        provider.expire_pending_players(Instant::now());

        // The first answer arrives after the slot expired. It must not reopen the player.
        provider
            .apply(Incoming::Reply {
                serial: 11,
                is_error: false,
                items: Vec::new(),
            })
            .expect("late reply is ignored, not an error");
        assert!(!provider.players.contains_key(bus));
        assert!(!provider.pending_players.contains_key(bus));

        // The re-request is answered with fresh serials and the player appears.
        stage_player(&mut provider, 2, bus, "Playing");
        assert!(provider.reconcile());
        let snapshot = provider.snapshot();
        assert_eq!(snapshot.active_bus_name, bus);
        assert_eq!(snapshot.playback, PlaybackState::Playing);
    }

    #[test]
    fn owner_replacement_drops_previous_owner_metadata_until_new_owner_answers() {
        let mut provider = offline_provider_for_test();
        let bus = "org.mpris.MediaPlayer2.restarted";
        stage_player(&mut provider, 1, bus, "Playing");
        assert!(provider.reconcile());
        assert_eq!(provider.snapshot().active_bus_name, bus);

        // The player restarted under a new unique name. Offline, the re-request cannot be sent and
        // returns an error; the old metadata must be gone either way.
        let _ = provider.apply_owner_changed(bus.to_owned(), ":1.1".to_owned(), ":1.9".to_owned());
        assert!(!provider.players.contains_key(bus));
        provider.reconcile();
        let snapshot = provider.snapshot();
        assert_eq!(
            snapshot.availability,
            flamewm_api::system::ServiceAvailability::Unavailable
        );
        assert!(snapshot.active_bus_name.is_empty());
    }
}
