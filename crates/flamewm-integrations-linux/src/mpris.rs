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
    /// ignored with nothing asking again, leaving the player hidden until its next `PropertiesChanged`.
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
mod tests;
