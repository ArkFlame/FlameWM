//! Minimal freedesktop notification server backed by `FlameWM`'s session D-Bus reactor.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::CString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
use dbus::arg::messageitem::MessageItem;
use dbus::arg::{ArgType, Array, Iter};
use dbus::strings::ErrorName;
use dbus::{Message, MessageType};
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_dbus_reactor::{
    BusKind, BusPump, BusWatch, MatchCallOutcome, MatchSubscription, MessageDisposition,
};

use crate::name_policy::{request_name_owned, session_name_request_policy};
use crate::notification_history::{
    HistoryWriter, NotificationHistory, PopupDecision, SuppressReason,
};
use inhibit::Inhibitions;

pub const NOTIFICATIONS_SERVICE: &str = "org.freedesktop.Notifications";
pub const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
pub const NOTIFICATIONS_INTERFACE: &str = "org.freedesktop.Notifications";

const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_INTERFACE: &str = "org.freedesktop.DBus";
const NAME_OWNER_CHANGED: &str = "NameOwnerChanged";
const NAME_LOST: &str = "NameLost";
const MAX_NOTIFICATIONS: usize = 64;
const MAX_NOTIFICATIONS_PER_SENDER: usize = 16;
const MAX_UI_UPDATES: usize = 256;
/// Longest summary or body kept; longer text is cut on a character boundary, never refused.
const MAX_TEXT_BYTES: usize = 8192;
const MAX_APP_NAME_BYTES: usize = 255;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(6);
const LOW_URGENCY_TIMEOUT: Duration = Duration::from_secs(3);
/// Most never-expiring toasts one source may hold. A newer one beyond this demotes the oldest of
/// that source to `DEFAULT_TIMEOUT`, so it still leaves the screen (and stays in the history).
const MAX_PERSISTENT_PER_SOURCE: usize = 3;
const MAX_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
const HISTORY_CAPACITY: usize = 200;
const HISTORY_FILE: &str = "flamewm/notification-history.tsv";
const HISTORY_SAVE_INTERVAL: Duration = Duration::from_millis(250);
/// Back-off before retrying a failed history save, so a full or read-only disk is not hammered.
const HISTORY_RETRY_INTERVAL: Duration = Duration::from_secs(5);
/// Longest shutdown waits for the history writer to land the final snapshot.
const HISTORY_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
/// Bound on a queued `RequestName` reply, measured from the request. Past it the request is dropped
/// and retried after `NAME_RETRY_INTERVAL`, so the reactor never waits on the bus for it.
const NAME_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const NAME_RETRY_INTERVAL: Duration = Duration::from_secs(5);
/// Re-check cadence for an outstanding image decode, ramped by the age of the newest job: 16 ms for
/// the first 50 ms, 50 ms until 250 ms, then 100 ms. A decode usually lands within the first ramp
/// step, so the consumer wakes about 25 times over the 2 s give-up window instead of 125.
const IMAGE_POLL_FAST: Duration = Duration::from_millis(16);
const IMAGE_POLL_MEDIUM: Duration = Duration::from_millis(50);
const IMAGE_POLL_SLOW: Duration = Duration::from_millis(100);
const IMAGE_POLL_FAST_UNTIL: Duration = Duration::from_millis(50);
const IMAGE_POLL_MEDIUM_UNTIL: Duration = Duration::from_millis(250);
/// Action buttons shown per toast or row; the `default` action is not counted here.
pub const MAX_VISIBLE_ACTIONS: usize = 3;
pub const DEFAULT_ACTION_KEY: &str = "default";
/// Image hints above these caps are ignored before any pixel data is decoded.
const MAX_IMAGE_EDGE: i32 = 512;
const MAX_IMAGE_BYTES: usize = 1024 * 1024;
/// Largest PNG file read for an absolute `image-path`; the same edge cap as `image-data`.
const MAX_IMAGE_PATH_BYTES: u64 = 1024 * 1024;
/// Largest edge of a decoded notification icon; larger images are downscaled once on receipt.
pub const NOTIFICATION_ICON_EDGE: u32 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationUrgency {
    Low,
    Normal,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationCloseReason {
    /// The timeout elapsed (spec reason 1).
    Expired,
    /// Dismissed by the user, or closed after an action was invoked (spec reason 2).
    Dismissed,
    /// Closed by a `CloseNotification` call (spec reason 3).
    Closed,
    /// Closed by the server for an undefined reason (spec reason 4).
    Undefined,
}

impl NotificationCloseReason {
    #[must_use]
    pub const fn wire_value(self) -> u32 {
        match self {
            Self::Expired => 1,
            Self::Dismissed => 2,
            Self::Closed => 3,
            Self::Undefined => 4,
        }
    }
}

/// One `(key, label)` pair from the `actions` argument. `default` is carried by
/// `NotificationView::default_action` instead of appearing in the visible button list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationAction {
    pub key: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationView {
    pub id: u32,
    pub app_name: String,
    /// Stable source identity: the validated `desktop-entry` hint. Mute and grouping key on it,
    /// never on `app_name`. `None` when the sender gave no valid identity; such a source can be
    /// closed but never muted, so a mute cannot reach unrelated applications.
    pub app_key: Option<String>,
    pub summary: String,
    pub body: String,
    pub urgency: NotificationUrgency,
    pub progress: Option<u8>,
    /// At most `MAX_VISIBLE_ACTIONS` non-default actions, in client order.
    pub actions: Vec<NotificationAction>,
    /// True when the client sent a `default` action, invoked by clicking the toast body.
    pub default_action: bool,
    /// Decoded `image-data` hint, already downscaled to `NOTIFICATION_ICON_EDGE`.
    pub image: Option<NotificationImage>,
    /// Fallback icon-theme name from `image-path`, `app_icon`, or `desktop-entry`, in that order.
    pub icon_name: Option<String>,
}

/// Straight RGBA8 pixels, row-major, `width * height * 4` bytes. The pixels are shared, so cloning
/// a view (history, replies, `Reset` snapshots) never copies them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationUiUpdate {
    Upsert(NotificationView),
    Close {
        id: u32,
        reason: NotificationCloseReason,
    },
    Reset(Vec<NotificationView>),
}

#[derive(Debug)]
struct Notification {
    view: NotificationView,
    sender: Option<String>,
    image_ticket: Option<Arc<()>>,
    expires_at: Option<Instant>,
    /// Wall-clock receive time of the latest update, shown as the toast timestamp.
    received_at_ms: u64,
    /// Resident notifications stay on screen after one of their actions is invoked.
    resident: bool,
}

/// The history entry behind a live notification id, and the sender allowed to replace it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HistoryLink {
    sender: Option<String>,
    seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderState {
    Stopped,
    Unavailable,
    /// A `RequestName` is queued on the reactor; its reply settles the state on a later turn.
    Requesting,
    Owned,
}

/// A `RequestName` queued without waiting, identified by the serial of its call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NameRequest {
    serial: u32,
    deadline: Instant,
}

/// A bus event about the notification well-known name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameEvent<'a> {
    /// `NameLost` addressed to this connection: another connection took the name.
    Lost,
    /// `NameOwnerChanged` for the name. An empty `new` means the name was released.
    OwnerChanged { old: &'a str, new: &'a str },
}

/// Pure ownership transition. A `NameLost`, or a handover from one non-empty owner to another,
/// while we own the name makes it unavailable. Acquisition (empty `old`) and release (empty
/// `new`) leave the state alone.
fn name_state_after(state: ProviderState, event: NameEvent<'_>) -> ProviderState {
    match (state, event) {
        (ProviderState::Owned, NameEvent::Lost) => ProviderState::Unavailable,
        (ProviderState::Owned, NameEvent::OwnerChanged { old, new })
            if !old.is_empty() && !new.is_empty() =>
        {
            ProviderState::Unavailable
        }
        _ => state,
    }
}

/// Pure retry rule for `on_ready`: reacquire only an unavailable name whose owner was released.
fn retries_name(state: ProviderState, name_freed: bool) -> bool {
    name_freed && state == ProviderState::Unavailable
}

/// The `RequestName` call for the notification name, with the session's replace policy.
fn request_name_call() -> FlameResult<Message> {
    Ok(
        Message::new_method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "RequestName")
            .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
            .append2(NOTIFICATIONS_SERVICE, session_name_request_policy().flags()),
    )
}

fn release_name_call() -> FlameResult<Message> {
    Ok(
        Message::new_method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "ReleaseName")
            .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
            .append1(NOTIFICATIONS_SERVICE),
    )
}

/// Whether a queued name request has outlived its reply bound at `now`.
fn name_request_expired(request: NameRequest, now: Instant) -> bool {
    now >= request.deadline
}

/// Settles a queued name request when `message` is its reply, and reports whether it was consumed.
/// Only a method return that grants the name (`request_name_owned`) makes the provider `Owned`; a
/// refusal or an error reply leaves it `Unavailable`, to be retried when the owner releases.
fn settle_name_reply(
    message: &Message,
    pending: &mut Option<NameRequest>,
    state: &mut ProviderState,
) -> bool {
    let Some(request) = *pending else {
        return false;
    };
    if message.get_reply_serial() != Some(request.serial) {
        return false;
    }
    *pending = None;
    let granted = message.msg_type() == MessageType::MethodReturn
        && message.read1::<u32>().is_ok_and(request_name_owned);
    *state = if granted {
        ProviderState::Owned
    } else {
        ProviderState::Unavailable
    };
    true
}

/// A nonblocking freedesktop notification owner. It declines the well-known name when another
/// desktop owns it, but replaces a stale owner on a `FlameWM` session. UI consumers drain typed
/// updates and service `next_deadline` by calling `expire`.
pub struct NotificationProvider {
    pump: BusPump,
    state: ProviderState,
    /// Owner-change rules. Dropping a handle sends `RemoveMatch`, so they live with the provider.
    owner_matches: Vec<MatchSubscription>,
    notifications: BTreeMap<u32, Notification>,
    updates: VecDeque<NotificationUiUpdate>,
    next_id: u32,
    history: NotificationHistory,
    history_path: Option<PathBuf>,
    persisted_revision: u64,
    /// Off-reactor writer for the history file; `None` when there is no path or no thread.
    history_writer: Option<HistoryWriter>,
    history_deadline: Option<Instant>,
    image_deadline: Option<Instant>,
    /// Set while the pointer rests on the toast: no toast expires, and resuming shifts every
    /// deadline by the paused span. `None` when expiry runs.
    expiry_paused_at: Option<Instant>,
    images: ImageWorker,
    /// Live notification ids (toasts and muted alike) mapped to their history entry.
    history_links: BTreeMap<u32, HistoryLink>,
    /// The queued `RequestName`, while the reactor waits for its reply.
    name_request: Option<NameRequest>,
    /// When an unanswered name request is requested again.
    name_retry_at: Option<Instant>,
    /// Applications holding Do Not Disturb through `Inhibit`.
    inhibitions: Inhibitions,
    /// The user's automatic Do Not Disturb setting. Off silences nothing automatically.
    auto_dnd_enabled: bool,
    /// Whether a focused window is fullscreen, as the shell reports it.
    fullscreen_dnd: bool,
}

/// `$XDG_STATE_HOME/flamewm/notification-history.tsv`, falling back to `~/.local/state`.
fn history_path() -> Option<PathBuf> {
    flamewm_api::paths::xdg_dir("XDG_STATE_HOME", ".local/state")
        .map(|base| base.join(HISTORY_FILE))
}

/// Arms a debounced save: when `dirty` and no save is already due, the deadline is `interval`
/// after `now`. Later changes before it fires join the same deadline, so a burst writes once.
fn arm_save_deadline(
    deadline: &mut Option<Instant>,
    dirty: bool,
    now: Instant,
    interval: Duration,
) {
    if dirty {
        deadline.get_or_insert(now + interval);
    }
}

/// Single coalesced expiry deadline over the active toasts. `None` for an empty or fully
/// non-expiring list, so the shell arms no reactor timer while nothing can expire.
fn earliest_deadline<'a>(notifications: impl Iterator<Item = &'a Notification>) -> Option<Instant> {
    notifications
        .filter_map(|notification| notification.expires_at)
        .min()
}

/// Source key for the per-source cap: the validated identity, else the name the sender gave.
fn source_key(view: &NotificationView) -> &str {
    view.app_key.as_deref().unwrap_or(view.app_name.as_str())
}

/// Called when `view` joins as a never-expiring toast. The oldest other never-expiring toasts of
/// its source beyond `MAX_PERSISTENT_PER_SOURCE` get `DEFAULT_TIMEOUT` instead, so they still
/// leave the screen on schedule and stay in the history. Ids ascend with age, so the first
/// match in map order is the oldest.
fn demote_excess_persistent(
    notifications: &mut BTreeMap<u32, Notification>,
    view: &NotificationView,
    now: Instant,
) {
    let source = source_key(view);
    let older: Vec<u32> = notifications
        .iter()
        .filter(|(id, notification)| {
            **id != view.id
                && notification.expires_at.is_none()
                && source_key(&notification.view) == source
        })
        .map(|(&id, _)| id)
        .collect();
    let excess = (older.len() + 1).saturating_sub(MAX_PERSISTENT_PER_SOURCE);
    for id in older.into_iter().take(excess) {
        if let Some(notification) = notifications.get_mut(&id) {
            notification.expires_at = Some(now + DEFAULT_TIMEOUT);
        }
    }
}

impl NotificationProvider {
    /// Test seam: serves a private bus at `address` and never reads or writes the XDG history.
    #[cfg(test)]
    pub(crate) fn connect_address(address: &str) -> FlameResult<Self> {
        Ok(Self {
            pump: BusPump::connect_address(address)?,
            state: ProviderState::Stopped,
            owner_matches: Vec::new(),
            notifications: BTreeMap::new(),
            updates: VecDeque::new(),
            next_id: 1,
            history: NotificationHistory::new(HISTORY_CAPACITY),
            history_links: BTreeMap::new(),
            name_request: None,
            name_retry_at: None,
            inhibitions: Inhibitions::default(),
            auto_dnd_enabled: true,
            fullscreen_dnd: false,
            history_path: None,
            persisted_revision: 0,
            history_writer: None,
            history_deadline: None,
            image_deadline: None,
            expiry_paused_at: None,
            images: ImageWorker::new(),
        })
    }

    /// Builds the provider over a session connection that is already open. The history file loads
    /// here on the calling thread, a small read. The shell's reconnect opens the connection on a
    /// worker thread and hands it to this constructor, so the reactor never dials.
    pub fn from_pump(pump: BusPump) -> Self {
        let history_path = history_path();
        let mut history = history_path.as_deref().map_or_else(
            || NotificationHistory::new(HISTORY_CAPACITY),
            |path| NotificationHistory::load_file(path, HISTORY_CAPACITY),
        );
        let persisted_revision = history.revision();
        // Loading happens first, on this thread; the writer only exists once a file can be written.
        // The writer's replica starts as the loaded state; from then on the store journals its
        // changes for the writer to replay. Without a writer, the store saves inline and keeps no log.
        let history_writer = history_path.clone().and_then(|path| {
            match HistoryWriter::spawn(path, history.replica(), HISTORY_RETRY_INTERVAL) {
                Ok(writer) => {
                    history.enable_journal();
                    Some(writer)
                }
                Err(error) => {
                    eprintln!(
                        "flamewm-notifications: history writer unavailable, saving on the reactor: {error}"
                    );
                    None
                }
            }
        });
        Self {
            pump,
            state: ProviderState::Stopped,
            owner_matches: Vec::new(),
            notifications: BTreeMap::new(),
            updates: VecDeque::new(),
            next_id: 1,
            history,
            history_links: BTreeMap::new(),
            name_request: None,
            name_retry_at: None,
            inhibitions: Inhibitions::default(),
            auto_dnd_enabled: true,
            fullscreen_dnd: false,
            history_path,
            persisted_revision,
            history_writer,
            history_deadline: None,
            image_deadline: None,
            expiry_paused_at: None,
            images: ImageWorker::new(),
        }
    }

    pub fn connect() -> FlameResult<Self> {
        BusPump::connect(BusKind::Session).map(Self::from_pump)
    }

    /// Recorded notifications, grouped and bounded, for the notification center.
    #[must_use]
    pub const fn history(&self) -> &NotificationHistory {
        &self.history
    }

    /// Mutations are debounced: the save runs at the history deadline, so a burst of clicks writes
    /// once. `stop` and `Drop` flush anything still pending.
    pub fn set_dnd(&mut self, enabled: bool) {
        self.history.set_dnd(enabled);
        self.schedule_history_save(Instant::now());
    }

    /// Feeds automatic Do Not Disturb: `enabled` is the user's setting, `fullscreen` whether the
    /// focused window is fullscreen. Application inhibitions add to these. Only new normal popups
    /// read the result, critical ones still show, and nothing is saved: it is not user state.
    pub fn set_auto_dnd(&mut self, enabled: bool, fullscreen: bool) {
        self.auto_dnd_enabled = enabled;
        self.fullscreen_dnd = fullscreen;
        self.sync_auto_dnd();
    }

    /// Whether automatic Do Not Disturb currently silences normal popups.
    #[must_use]
    pub fn auto_dnd_active(&self) -> bool {
        self.history.auto_dnd()
    }

    /// Recomputes the history's automatic Do Not Disturb from the setting, the fullscreen input and
    /// the held inhibitions. Called after every turn that may change an input.
    fn sync_auto_dnd(&mut self) {
        let active =
            self.auto_dnd_enabled && (self.fullscreen_dnd || !self.inhibitions.is_empty());
        self.history.set_auto_dnd(active);
    }

    /// Mutes or unmutes the source identified by `app_key` (a [`NotificationView::app_key`]).
    /// Returns false when the mute set is full and `app_key` cannot be added. Idempotent: a repeat
    /// does not rewrite the history file.
    pub fn set_app_muted(&mut self, app_key: &str, muted: bool) -> bool {
        let before = self.history.revision();
        let applied = self.history.set_app_muted(app_key, muted);
        if self.history.revision() != before {
            self.schedule_history_save(Instant::now());
        }
        applied
    }

    /// Muted source identities, sorted.
    pub fn muted_apps(&self) -> impl Iterator<Item = &str> {
        self.history.muted_apps()
    }

    /// Closes every active popup from the source `app_key`, reporting reason 2 for each. Other
    /// sources and the underlying applications are untouched. Returns how many were closed.
    pub fn dismiss_app(&mut self, app_key: &str) -> FlameResult<usize> {
        let ids: Vec<u32> = self
            .notifications
            .iter()
            .filter(|(_, notification)| notification.view.app_key.as_deref() == Some(app_key))
            .map(|(id, _)| *id)
            .collect();
        // A failed close still removes its toast, so every remaining toast of the source is closed
        // too; a `?` here would leave muted toasts on screen. The first failure is reported.
        let mut first_error = None;
        for id in &ids {
            if let Err(error) = self.dismiss(*id)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        first_error.map_or(Ok(ids.len()), Err)
    }

    pub fn remove_history_entry(&mut self, seq: u64) -> bool {
        let removed = self.history.remove(seq);
        self.schedule_history_save(Instant::now());
        removed
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        self.schedule_history_save(Instant::now());
    }

    /// Arms the coalesced history deadline when there is unsaved history.
    fn schedule_history_save(&mut self, now: Instant) {
        let dirty =
            self.history_path.is_some() && self.history.revision() != self.persisted_revision;
        arm_save_deadline(
            &mut self.history_deadline,
            dirty,
            now,
            HISTORY_SAVE_INTERVAL,
        );
    }

    /// Saves history when it changed since the last save. With a writer, the changes since the last
    /// save are handed over as a journal and replayed there, so the reactor neither encodes nor
    /// copies the history, and the file is appended to when only entries were added. Without a
    /// writer the store saves inline. A failure is reported, never fatal: the writer retries its own
    /// failed saves, and an inline failure is retried after `HISTORY_RETRY_INTERVAL`.
    fn persist_history(&mut self) {
        self.history_deadline = None;
        let revision = self.history.revision();
        if revision == self.persisted_revision {
            return;
        }
        let Some(path) = self.history_path.as_deref() else {
            self.persisted_revision = revision;
            return;
        };
        let written: std::io::Result<()> = match &self.history_writer {
            Some(writer) => {
                writer.submit(&mut self.history);
                Ok(())
            }
            None => self.history.save_file(path),
        };
        match written {
            Ok(()) => self.persisted_revision = revision,
            Err(error) => {
                eprintln!("flamewm-notifications: saving notification history failed: {error}");
                self.history_deadline = Some(Instant::now() + HISTORY_RETRY_INTERVAL);
            }
        }
    }

    /// Startup path: owns the name only if no existing server owns it, or a stale owner can be
    /// replaced on a `FlameWM` session. It blocks up to 2 s for the reply, because the shell needs
    /// the answer before it builds the host. Reactor paths use [`Self::request_name`], which never
    /// waits. The name-owner watch retries an unavailable provider once that owner exits.
    pub fn start(&mut self) -> FlameResult<bool> {
        if self.state == ProviderState::Owned {
            return Ok(true);
        }
        if self.owner_matches.is_empty() {
            // Queued before the name request, so no owner change after it is missed.
            self.owner_matches = self.add_owner_matches()?;
        }
        let reply = self
            .pump
            .send_with_reply(request_name_call()?, Duration::from_secs(2))?;
        if reply.msg_type() == MessageType::Error {
            return Err(FlameError::unavailable(
                "notification D-Bus name request failed",
            ));
        }
        // This blocking request supersedes a queued one: the queued deadline must not settle the state
        // later, and the queued reply is unmatched from here on. A refused call may still leave the
        // queued one to be granted, so it is retried.
        let superseded = self.name_request.take().is_some();
        self.name_retry_at = None;
        let code = reply.read1::<u32>();
        let owned = code.as_ref().is_ok_and(|code| request_name_owned(*code));
        self.state = if owned {
            ProviderState::Owned
        } else {
            ProviderState::Unavailable
        };
        if !owned && superseded {
            self.name_retry_at = Some(Instant::now() + NAME_RETRY_INTERVAL);
        }
        match code {
            Ok(_) => Ok(owned),
            Err(error) => Err(FlameError::invalid(format!(
                "notification D-Bus name reply is invalid: {error}"
            ))),
        }
    }

    /// Reactor path: queues `RequestName` and returns at once. The reply settles the state on a
    /// later [`Self::on_ready`] turn. A request with no reply within `NAME_REQUEST_TIMEOUT` is
    /// retried after `NAME_RETRY_INTERVAL`. A refused name leaves the provider unavailable, as
    /// `start` does.
    pub fn request_name(&mut self) -> FlameResult<()> {
        self.queue_name_request(Instant::now())
    }

    fn queue_name_request(&mut self, now: Instant) -> FlameResult<()> {
        if matches!(self.state, ProviderState::Owned | ProviderState::Requesting) {
            return Ok(());
        }
        if self.owner_matches.is_empty() {
            self.owner_matches = self.add_owner_matches()?;
        }
        let serial = self.pump.send(request_name_call()?)?;
        self.name_request = Some(NameRequest {
            serial,
            deadline: now + NAME_REQUEST_TIMEOUT,
        });
        self.name_retry_at = None;
        self.state = ProviderState::Requesting;
        Ok(())
    }

    /// Times out a queued name request that got no reply and runs a due retry. A retry only applies
    /// to an unavailable provider, so a stopped one never reacquires the name.
    fn check_name_request(&mut self, now: Instant) {
        if let Some(request) = self.name_request
            && name_request_expired(request, now)
        {
            self.name_request = None;
            self.state = ProviderState::Unavailable;
            self.name_retry_at = Some(now + NAME_RETRY_INTERVAL);
            eprintln!("flamewm-integrations: notification name request got no reply; retrying");
        }
        if self.name_retry_at.is_some_and(|at| at <= now) {
            self.name_retry_at = None;
            if self.state == ProviderState::Unavailable
                && let Err(error) = self.queue_name_request(now)
            {
                eprintln!("flamewm-integrations: notification name retry failed: {error}");
            }
        }
    }

    /// Queues the owner-change rules; the daemon's replies are read later by `check_owner_matches`,
    /// so a stalled bus never blocks the reactor on `AddMatch`.
    fn add_owner_matches(&self) -> FlameResult<Vec<MatchSubscription>> {
        // The own-name rule drives ownership transitions. The `arg2=''` rule reports every name
        // that leaves the bus, so toasts from a vanished client are dropped instead of holding a
        // bounded slot forever.
        Ok(vec![
            self.pump.add_match(
                "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.freedesktop.Notifications'",
            )?,
            self.pump.add_match(
                "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg2=''",
            )?,
        ])
    }

    /// Reads the owner-change acknowledgments without blocking. A rule the daemon rejects or never
    /// answers is logged and dropped: the name keeps its current owner, but this provider stops
    /// watching for owner changes until `start` runs again.
    fn check_owner_matches(&mut self, now: Instant) {
        // Expire before the early return: calls queued by subscriptions already dropped (the
        // `RemoveMatch` from a failed watch) keep a deadline in the pump, and the wake armed for it
        // must be able to clear it, or the reactor would re-fire at once.
        self.pump.poll_match_calls(now);
        if self.owner_matches.is_empty() {
            return;
        }
        let mut failure = None;
        for subscription in &self.owner_matches {
            match subscription.poll(now) {
                MatchCallOutcome::Pending | MatchCallOutcome::Ready => {}
                MatchCallOutcome::Failed(error) => failure = Some(error),
                MatchCallOutcome::Expired => failure = Some("match call timed out".to_owned()),
            }
        }
        if let Some(error) = failure {
            eprintln!("flamewm-notifications: owner-change watch failed: {error}");
            self.owner_matches.clear();
        }
    }

    pub fn stop(&mut self) -> FlameResult<()> {
        self.persist_history();
        let owned = self.state == ProviderState::Owned;
        // A queued request can still be granted by the bus, so it is released too. The bus runs one
        // connection's calls in order, so this release lands after the request. The late reply is
        // then unmatched and ignored.
        let pending = self.name_request.take().is_some();
        self.name_retry_at = None;
        self.state = ProviderState::Stopped;
        self.close_all_toasts();
        if pending {
            return self.pump.send(release_name_call()?).map(|_| ());
        }
        if !owned {
            return Ok(());
        }
        let reply = self
            .pump
            .send_with_reply(release_name_call()?, Duration::from_secs(2))?;
        if reply.msg_type() == MessageType::Error {
            return Err(FlameError::unavailable(
                "notification D-Bus name release failed",
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.pump.watch_or_quiet()
    }

    /// Hands out the image decode wake's read end, once. The shell registers it with the reactor,
    /// and the registration owns it from then on, so a finished raster is applied without waiting
    /// for the ramped poll.
    pub fn take_image_wake(&mut self) -> Option<ImageWake> {
        self.images.take_wake()
    }

    /// Applies the decodes that finished since the last turn. The caller drains the wake first;
    /// the provider no longer reads the pipe itself.
    pub fn apply_finished_images(&mut self, now: Instant) {
        self.apply_images(now);
    }

    /// Handles one bounded reactor turn and sends generated closure signals after dispatch.
    pub fn on_ready(&mut self) -> FlameResult<usize> {
        self.expire(Instant::now())?;
        let mut signals = Vec::new();
        let mut name_freed = false;
        let was_owned = self.state == ProviderState::Owned;
        let state = &mut self.state;
        let name_request = &mut self.name_request;
        let notifications = &mut self.notifications;
        let updates = &mut self.updates;
        let next_id = &mut self.next_id;
        let history = &mut self.history;
        let links = &mut self.history_links;
        let images = &mut self.images;
        let inhibitions = &mut self.inhibitions;
        let count = self.pump.on_ready(|message| {
            if settle_name_reply(message, name_request, state) {
                return MessageDisposition::Handled;
            }
            handle_message(
                message,
                &mut *state,
                notifications,
                updates,
                next_id,
                history,
                links,
                images,
                inhibitions,
                &mut signals,
                &mut name_freed,
                Instant::now(),
            )
        })?;
        self.sync_auto_dnd();
        self.schedule_history_save(Instant::now());
        for signal in signals {
            self.pump.send(signal)?;
        }
        if was_owned && self.state == ProviderState::Unavailable {
            // Another connection took the name. We no longer serve it, so toasts we showed are
            // closed, and their expiry timers go with them.
            self.close_all_toasts();
        }
        if retries_name(self.state, name_freed) {
            // The previous owner released the notification name; try again instead of leaving the
            // shell without notifications for the rest of the session. The request is queued, so
            // the reactor does not wait for the bus here.
            if let Err(error) = self.queue_name_request(Instant::now()) {
                eprintln!("flamewm-integrations: notification name retry failed: {error}");
            }
        }
        self.apply_images(Instant::now());
        Ok(count)
    }

    /// Drops every active toast and reports each as closed for the UI. Emits no D-Bus signal.
    fn close_all_toasts(&mut self) {
        let ids: Vec<_> = self.notifications.keys().copied().collect();
        self.notifications.clear();
        for id in ids {
            self.push_update(NotificationUiUpdate::Close {
                id,
                reason: NotificationCloseReason::Undefined,
            });
        }
    }

    /// Services provider deadlines and emits `NotificationClosed` for expired entries. Also settles
    /// owner-change match acknowledgments that passed their timeout, so the pump deadline in
    /// [`Self::next_deadline`] is cleared by the wake it arms.
    pub fn expire(&mut self, now: Instant) -> FlameResult<usize> {
        self.check_owner_matches(now);
        self.check_name_request(now);
        if self.history_deadline.is_some_and(|at| at <= now) {
            self.persist_history();
        }
        // Most turns are D-Bus activity with no toast due; skip the scan and the
        // id Vec until the earliest deadline actually passes.
        let expired: Vec<_> = if self.expiry_paused_at.is_none()
            && earliest_deadline(self.notifications.values()).is_some_and(|at| at <= now)
        {
            self.notifications
                .iter()
                .filter_map(|(&id, notification)| {
                    notification
                        .expires_at
                        .is_some_and(|at| at <= now)
                        .then_some(id)
                })
                .collect()
        } else {
            Vec::new()
        };
        for id in &expired {
            self.close_active(*id, NotificationCloseReason::Expired)?;
        }
        if self.image_deadline.is_some_and(|at| at <= now) {
            self.apply_images(now);
        }
        Ok(expired.len())
    }

    fn apply_images(&mut self, now: Instant) {
        self.images
            .apply_ready(&mut self.notifications, &mut self.updates);
        // The ramped poll only runs while a recent decode is outstanding; `next_poll` gives up on
        // older jobs, so a stuck decode leaves no wake behind.
        self.image_deadline = self.images.next_poll(now);
    }

    /// Dismiss one active notification from the UI and report the standard close reason.
    pub fn dismiss(&mut self, id: u32) -> FlameResult<bool> {
        if !self.notifications.contains_key(&id) {
            return Ok(false);
        }
        self.close_active(id, NotificationCloseReason::Dismissed)?;
        Ok(true)
    }

    /// Invokes `key` on an active notification from the UI. Emits `ActionInvoked`, then closes
    /// the notification with reason 2 unless it is resident. Returns false for unknown ids and
    /// keys that the notification did not advertise.
    pub fn invoke_action(&mut self, id: u32, key: &str) -> FlameResult<bool> {
        let Some(notification) = self.notifications.get(&id) else {
            return Ok(false);
        };
        if !action_advertised(&notification.view, key) {
            return Ok(false);
        }
        let resident = notification.resident;
        self.pump.send(action_invoked_signal(id, key))?;
        if !resident {
            self.close_active(id, NotificationCloseReason::Dismissed)?;
        }
        Ok(true)
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let toast = if self.expiry_paused_at.is_none() {
            earliest_deadline(self.notifications.values())
        } else {
            None
        };
        toast
            .into_iter()
            .chain(self.history_deadline)
            .chain(self.image_deadline)
            .chain(self.name_request.map(|request| request.deadline))
            .chain(self.name_retry_at)
            .chain(self.pump.next_match_deadline())
            .min()
    }

    #[must_use]
    pub fn drain_ui_updates(&mut self) -> Vec<NotificationUiUpdate> {
        self.updates.drain(..).collect()
    }

    #[must_use]
    pub fn active(&self) -> Vec<NotificationView> {
        self.notifications
            .values()
            .map(|notification| notification.view.clone())
            .collect()
    }

    /// Receive time of the newest active notification, in milliseconds since the Unix epoch.
    #[must_use]
    pub fn newest_active_received_ms(&self) -> Option<u64> {
        self.notifications
            .values()
            .next_back()
            .map(|notification| notification.received_at_ms)
    }

    /// Number of active toasts, including the newest.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.notifications.len()
    }

    /// Pauses or resumes toast expiry (the pointer is on the toast). Resuming moves every deadline
    /// by the paused span, so each toast keeps the time it had left. A toast that arrives while
    /// paused is extended by the paused span too: the ingest path has no clock to pause.
    pub fn set_expiry_paused(&mut self, paused: bool, now: Instant) {
        match (paused, self.expiry_paused_at) {
            (true, None) => self.expiry_paused_at = Some(now),
            (false, Some(since)) => {
                let span = now.saturating_duration_since(since);
                for notification in self.notifications.values_mut() {
                    notification.expires_at = notification.expires_at.map(|at| at + span);
                }
                self.expiry_paused_at = None;
            }
            _ => {}
        }
    }

    /// The newest active toast alone (highest server-assigned id): the one view the toast surface
    /// shows, without copying every other active view and its icon pixels.
    #[must_use]
    pub fn newest_active(&self) -> Option<NotificationView> {
        self.notifications
            .values()
            .next_back()
            .map(|notification| notification.view.clone())
    }

    fn push_update(&mut self, update: NotificationUiUpdate) {
        push_update(&mut self.updates, &self.notifications, update);
    }

    /// Removes an active toast, reports it to the UI, and emits `NotificationClosed` with `reason`.
    fn close_active(&mut self, id: u32, reason: NotificationCloseReason) -> FlameResult<()> {
        self.notifications.remove(&id);
        self.push_update(NotificationUiUpdate::Close { id, reason });
        self.pump.send(closed_signal(id, reason))?;
        Ok(())
    }
}

impl Drop for NotificationProvider {
    fn drop(&mut self) {
        self.notifications.clear();
        self.persist_history();
        // The final snapshot is queued above; joining the writer lands it before the process exits.
        if let Some(writer) = self.history_writer.take() {
            writer.finish(HISTORY_FLUSH_TIMEOUT);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_message(
    message: &Message,
    state: &mut ProviderState,
    notifications: &mut BTreeMap<u32, Notification>,
    updates: &mut VecDeque<NotificationUiUpdate>,
    next_id: &mut u32,
    history: &mut NotificationHistory,
    links: &mut BTreeMap<u32, HistoryLink>,
    images: &mut ImageWorker,
    inhibitions: &mut Inhibitions,
    signals: &mut Vec<Message>,
    name_freed: &mut bool,
    now: Instant,
) -> MessageDisposition {
    if message.msg_type() == MessageType::Signal
        && message.sender().as_deref() == Some(DBUS_SERVICE)
        && message.interface().is_some_and(|v| v == DBUS_INTERFACE)
        && message.path().is_some_and(|v| v == DBUS_PATH)
    {
        if message.member().is_some_and(|v| v == NAME_LOST) {
            if message.read1::<&str>().ok() == Some(NOTIFICATIONS_SERVICE) {
                *state = name_state_after(*state, NameEvent::Lost);
            }
            return MessageDisposition::Handled;
        }
        if message.member().is_some_and(|v| v == NAME_OWNER_CHANGED) {
            if let Ok((name, old_owner, new_owner)) = message.read3::<&str, &str, &str>() {
                if name == NOTIFICATIONS_SERVICE {
                    *state = name_state_after(
                        *state,
                        NameEvent::OwnerChanged {
                            old: old_owner,
                            new: new_owner,
                        },
                    );
                    if new_owner.is_empty() {
                        *name_freed = true;
                    }
                } else if new_owner.is_empty() {
                    // A client left the bus, so its toasts can never be closed or replaced by it,
                    // and an inhibition it holds would otherwise outlive it.
                    close_client_toasts(notifications, updates, signals, name);
                    inhibitions.release_owner(name);
                }
            }
            return MessageDisposition::Handled;
        }
    }
    let owned = *state == ProviderState::Owned;
    if message.msg_type() != MessageType::MethodCall
        || message.path().is_none_or(|path| path != NOTIFICATIONS_PATH)
        || message
            .interface()
            .is_none_or(|interface| interface != NOTIFICATIONS_INTERFACE)
    {
        return MessageDisposition::Unhandled;
    }
    if !owned {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.ServiceUnknown",
            "notification service is unavailable",
        );
    }
    match message.member().map(|member| member.to_string()).as_deref() {
        Some("GetCapabilities") if message.iter_init().arg_type() == ArgType::Invalid => {
            // Only what is implemented: body text is plain (markup stripped), the shell renders
            // action buttons, and `Inhibit` holds Do Not Disturb. No `body-markup`, `icon-static`
            // or `persistence`.
            MessageDisposition::Reply(message.method_return().append1(vec![
                "actions".to_owned(),
                "body".to_owned(),
                "inhibitions".to_owned(),
            ]))
        }
        Some("GetServerInformation") if message.iter_init().arg_type() == ArgType::Invalid => {
            MessageDisposition::Reply(
                message
                    .method_return()
                    .append1("FlameWM")
                    .append1("ArkFlame Studios")
                    .append1(env!("CARGO_PKG_VERSION"))
                    .append1("1.2"),
            )
        }
        Some("Notify") => notify(
            message,
            notifications,
            updates,
            next_id,
            history,
            links,
            images,
            now,
        ),
        Some("CloseNotification") => close_notification(message, notifications, updates, signals),
        Some("Inhibit") => inhibit::inhibit_call(message, inhibitions),
        Some("UnInhibit") => inhibit::uninhibit_call(message, inhibitions),
        Some(_) => error_reply(
            message,
            "org.freedesktop.DBus.Error.UnknownMethod",
            "unsupported notification method",
        ),
        None => error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "notification method has no member name",
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn notify(
    message: &Message,
    notifications: &mut BTreeMap<u32, Notification>,
    updates: &mut VecDeque<NotificationUiUpdate>,
    next_id: &mut u32,
    history: &mut NotificationHistory,
    links: &mut BTreeMap<u32, HistoryLink>,
    images: &mut ImageWorker,
    now: Instant,
) -> MessageDisposition {
    let mut args = message.iter_init();
    let mut read_metadata = || {
        let app_name = args.read::<&str>().ok()?;
        let replaces_id = args.read::<u32>().ok()?;
        let app_icon = args.read::<&str>().ok()?;
        let summary = args.read::<&str>().ok()?;
        let body = args.read::<&str>().ok()?;
        if args.arg_type() != ArgType::Array || args.signature() != "as" {
            return None;
        }
        let actions = args.read::<Array<&str, Iter<'_>>>().ok()?;
        if args.arg_type() != ArgType::Array || args.signature() != "a{sv}" {
            return None;
        }
        let hints = args.recurse(ArgType::Array)?;
        args.next();
        let timeout = args.read::<i32>().ok()?;
        (args.arg_type() == ArgType::Invalid).then_some((
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            hints,
            timeout,
        ))
    };
    let Some((app_name, replaces_id, app_icon, summary, body, actions, hints, timeout)) =
        read_metadata()
    else {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "invalid Notify arguments",
        );
    };
    // Oversized text is cut to the supported size instead of refusing the whole notification, so a
    // long body still reaches the toast and the history.
    let app_name = parse::cap_text(app_name, MAX_APP_NAME_BYTES);
    let summary = parse::cap_text(summary, MAX_TEXT_BYTES);
    let body = parse::cap_text(body, MAX_TEXT_BYTES);
    let parsed = parse::parse_hints(hints);
    let urgency = parsed.urgency;
    let (actions, default_action) = parse::parse_actions(actions);
    // A replacement names an id that the same sender still holds: an active toast, or a notification
    // with a live history link. A muted source never gets a toast, so only the link can find it.
    let sender = message.sender();
    let sender = sender.as_deref();
    let replacing_toast = notifications
        .get(&replaces_id)
        .is_some_and(|active| active.sender.as_deref() == sender);
    let linked = links
        .get(&replaces_id)
        .filter(|link| link.sender.as_deref() == sender)
        .map(|link| link.seq);
    let mut view = NotificationView {
        id: 0,
        app_name: app_name.to_owned(),
        app_key: parsed.desktop_entry.and_then(valid_app_key),
        summary: sanitize_markup(summary),
        body: sanitize_markup(body),
        urgency,
        progress: parsed.progress,
        actions,
        default_action,
        image: None,
        icon_name: icon_name_for(&parsed, app_icon),
    };
    let decision = history.popup_decision(view.app_key.as_deref(), urgency);
    let muted = decision == PopupDecision::Suppress(SuppressReason::AppMuted);
    // A replacement that names a live entry updates that entry whether its popup shows or not, as
    // Plasma replaces in place: `Notify` keeps `replaces_id`. A name with no live entry is a new one.
    let replacing = replacing_toast || linked.is_some();
    // Plasma re-applies Do Not Disturb to every replacement but a critical one, so a normal update
    // to a visible toast hides it. A progress update still passes, so a running job keeps its bar.
    // A muted source never shows, even when it replaces an active toast.
    let decision = if replacing_toast
        && !muted
        && (decision == PopupDecision::Show || view.progress.is_some())
    {
        PopupDecision::Show
    } else {
        decision
    };
    if decision != PopupDecision::Show && replacing && notifications.remove(&replaces_id).is_some()
    {
        // A hidden replacement (muted or Do Not Disturb) hides the old toast but keeps the id:
        // `Notify` returns `replaces_id` unchanged, and the spec defines no NotificationClosed for a
        // replacement.
        // Sending one would announce a closure for an id the reply still hands back, and its
        // reason 2 would read as a user dismissal (flamewm-screenshot treats that as a stop).
        // A later CloseNotification for this id finds nothing and emits nothing.
        push_update(
            updates,
            notifications,
            NotificationUiUpdate::Close {
                id: replaces_id,
                reason: NotificationCloseReason::Undefined,
            },
        );
    }
    // A repeat of the same content without an explicit target coalesces into the
    // active toast instead of consuming another bounded slot. Explicit replaces_id
    // stays authoritative and is handled by `replacing` above.
    let coalesce_id = if decision == PopupDecision::Show && !replacing {
        duplicate_id(notifications, &view, sender)
    } else {
        None
    };
    if decision == PopupDecision::Show
        && !replacing
        && coalesce_id.is_none()
        && (notifications.len() >= MAX_NOTIFICATIONS
            || (sender.is_some()
                && notifications
                    .values()
                    .filter(|active| active.sender.as_deref() == sender)
                    .count()
                    >= MAX_NOTIFICATIONS_PER_SENDER))
    {
        // The toast is refused, but the history keeps it like every other notification, so the
        // centre still lists it. An identical repeat of the newest entry is not stored twice.
        let refused_at_ms = epoch_millis();
        if !history.is_repeat_of_newest(&view, refused_at_ms) {
            store_history(history, &view, refused_at_ms, None, parsed.transient);
        }
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.LimitsExceeded",
            "too many active notifications",
        );
    }
    let id = if replacing {
        replaces_id
    } else if let Some(id) = coalesce_id {
        id
    } else {
        let Some(id) = allocate_id(notifications, next_id) else {
            return error_reply(
                message,
                "org.freedesktop.DBus.Error.LimitsExceeded",
                "notification identifiers exhausted",
            );
        };
        id
    };
    view.id = id;
    let received_at_ms = epoch_millis();
    // A coalesced repeat is already on screen with the same content, so its entry is left alone.
    // A replacement, shown or muted, updates the entry it names. Otherwise a repeat of the newest
    // entry is not recorded again, so a looping sender cannot evict other applications' entries.
    if coalesce_id.is_none() {
        let stored = if replacing {
            store_history(history, &view, received_at_ms, linked, parsed.transient)
        } else if history.is_repeat_of_newest(&view, received_at_ms) {
            None
        } else {
            store_history(history, &view, received_at_ms, None, parsed.transient)
        };
        match stored {
            Some(seq) => remember_link(links, id, sender, seq),
            None => {
                links.remove(&id);
            }
        }
    }
    if decision == PopupDecision::Show {
        let path = parsed
            .image_path
            .filter(|path| path.len() <= 4096)
            .map(str::trim)
            .filter(|path| path.starts_with('/') || path.starts_with("file://"));
        // An exact repeat keeps the icon already decoded for this toast, and a decode still in
        // flight, so a full worker queue or a slow decode does not blank it. A new decode replaces
        // the pending one when it is submitted; otherwise the pending one still lands.
        let (kept_image, kept_ticket) = coalesce_id
            .and_then(|_| notifications.get(&id))
            .map_or((None, None), |active| {
                (active.view.image.clone(), active.image_ticket.clone())
            });
        view.image = kept_image;
        let image_ticket = images
            .submit(id, sender, parsed.image, path)
            .or(kept_ticket);
        let expires_at = expiration(timeout, urgency).map(|duration| now + duration);
        if expires_at.is_none() {
            demote_excess_persistent(notifications, &view, now);
        }
        notifications.insert(
            id,
            Notification {
                view: view.clone(),
                sender: sender.map(str::to_owned),
                image_ticket,
                expires_at,
                received_at_ms,
                resident: parsed.resident,
            },
        );
        push_update(updates, notifications, NotificationUiUpdate::Upsert(view));
    }
    MessageDisposition::Reply(message.method_return().append1(id))
}

fn epoch_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn close_notification(
    message: &Message,
    notifications: &mut BTreeMap<u32, Notification>,
    updates: &mut VecDeque<NotificationUiUpdate>,
    signals: &mut Vec<Message>,
) -> MessageDisposition {
    let mut args = message.iter_init();
    let Ok(id) = args.read::<u32>() else {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "invalid CloseNotification arguments",
        );
    };
    if args.arg_type() != ArgType::Invalid {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "invalid CloseNotification arguments",
        );
    }
    // The spec closes by id alone: it never scopes the call to the notification's
    // creator, so a client that reconnected still owns its earlier ids.
    if notifications.remove(&id).is_some() {
        push_update(
            updates,
            notifications,
            NotificationUiUpdate::Close {
                id,
                reason: NotificationCloseReason::Closed,
            },
        );
        signals.push(closed_signal(id, NotificationCloseReason::Closed));
    }
    MessageDisposition::Reply(message.method_return())
}

/// Drops every active toast sent by `name` and returns their ids in ascending order.
fn remove_for_sender(notifications: &mut BTreeMap<u32, Notification>, name: &str) -> Vec<u32> {
    let ids: Vec<_> = notifications
        .iter()
        .filter_map(|(&id, active)| (active.sender.as_deref() == Some(name)).then_some(id))
        .collect();
    for id in &ids {
        notifications.remove(id);
    }
    ids
}

/// Closes every toast sent by a vanished client, in the same way as a server-side closure.
fn close_client_toasts(
    notifications: &mut BTreeMap<u32, Notification>,
    updates: &mut VecDeque<NotificationUiUpdate>,
    signals: &mut Vec<Message>,
    name: &str,
) {
    let ids = remove_for_sender(notifications, name);
    for id in &ids {
        push_update(
            updates,
            notifications,
            NotificationUiUpdate::Close {
                id: *id,
                reason: NotificationCloseReason::Undefined,
            },
        );
        signals.push(closed_signal(*id, NotificationCloseReason::Undefined));
    }
}

fn push_update(
    updates: &mut VecDeque<NotificationUiUpdate>,
    notifications: &BTreeMap<u32, Notification>,
    update: NotificationUiUpdate,
) {
    if updates.len() >= MAX_UI_UPDATES {
        updates.clear();
        updates.push_back(NotificationUiUpdate::Reset(
            notifications
                .values()
                .map(|notification| notification.view.clone())
                .collect(),
        ));
    } else {
        updates.push_back(update);
    }
}

mod image;
mod inhibit;
mod parse;

pub use image::*;
pub use parse::*;
fn allocate_id(notifications: &BTreeMap<u32, Notification>, next_id: &mut u32) -> Option<u32> {
    for _ in 0..=notifications.len() {
        let id = *next_id;
        *next_id = next_id.wrapping_add(1).max(1);
        if id != 0 && !notifications.contains_key(&id) {
            return Some(id);
        }
    }
    None
}

/// Content identity of an active toast, used only to coalesce an unaddressed repeat.
/// Explicit `replaces_id` always wins; this key never overrides a client-chosen target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DuplicateKey<'a> {
    app_name: &'a str,
    summary: &'a str,
    body: &'a str,
    urgency: NotificationUrgency,
    progress: Option<u8>,
    actions: &'a [NotificationAction],
    default_action: bool,
    icon_name: Option<&'a str>,
}

impl<'a> DuplicateKey<'a> {
    fn of(view: &'a NotificationView) -> Self {
        Self {
            app_name: &view.app_name,
            summary: &view.summary,
            body: &view.body,
            urgency: view.urgency,
            progress: view.progress,
            actions: &view.actions,
            default_action: view.default_action,
            icon_name: view.icon_name.as_deref(),
        }
    }
}

/// Id of the active toast whose content matches `view`, for coalescing repeats.
/// Uses sender and presentation metadata so coalescing never depends on decode completion.
fn duplicate_id(
    notifications: &BTreeMap<u32, Notification>,
    view: &NotificationView,
    sender: Option<&str>,
) -> Option<u32> {
    let key = DuplicateKey::of(view);
    notifications.iter().find_map(|(&id, active)| {
        (active.sender.as_deref() == sender && DuplicateKey::of(&active.view) == key).then_some(id)
    })
}

/// Writes `view` to history and returns the key of its entry, or `None` when it is not stored.
/// `previous` is the key of the entry a replacement names. That entry is replaced in place: it keeps
/// its key, takes the new content and time, and moves to the newest position, so a replacement never
/// adds a second row. When the previous entry is gone (evicted, cleared or removed), the replacement
/// is added as a new entry. A transient notification is never added, but it still updates an entry
/// that already exists.
fn store_history(
    history: &mut NotificationHistory,
    view: &NotificationView,
    received_at_ms: u64,
    previous: Option<u64>,
    transient: bool,
) -> Option<u64> {
    if let Some(seq) = previous
        && history.replace(seq, view.clone(), received_at_ms)
    {
        return Some(seq);
    }
    if transient {
        return None;
    }
    history.record(view.clone(), received_at_ms);
    history.entries().next().map(|entry| entry.seq)
}

/// Remembers which history entry live notification `id` owns, so a later replacement can find it.
/// The map is capped at the history capacity; the smallest id goes first, since ids are handed out
/// in ascending order.
fn remember_link(links: &mut BTreeMap<u32, HistoryLink>, id: u32, sender: Option<&str>, seq: u64) {
    if !links.contains_key(&id) && links.len() >= HISTORY_CAPACITY {
        links.pop_first();
    }
    links.insert(
        id,
        HistoryLink {
            sender: sender.map(str::to_owned),
            seq,
        },
    );
}

fn closed_signal(id: u32, reason: NotificationCloseReason) -> Message {
    Message::new_signal(
        NOTIFICATIONS_PATH,
        NOTIFICATIONS_INTERFACE,
        "NotificationClosed",
    )
    .expect("constant notification signal identifiers are valid")
    .append2(id, reason.wire_value())
}

/// Icon-theme names are plain names; absolute paths and URIs are not decoded here.
/// Accepts a `desktop-entry` hint only when it is a plausible desktop file ID: 1 to 128 ASCII
/// letters, digits, `.`, `-` or `_`, not starting with `.` and without `..`. Anything else is an
/// unstable identity, so the source cannot be muted. Clients may spoof this hint, so it names the
/// mute target only; it never grants any privilege.
pub(crate) fn valid_app_key(name: &str) -> Option<String> {
    let name = name.strip_suffix(".desktop").unwrap_or(name);
    let plausible = (1..=128).contains(&name.len())
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
    plausible.then(|| name.to_owned())
}

fn icon_name_hint(name: &str) -> Option<String> {
    if name.len() > 255 {
        return None;
    }
    let name = name.trim();
    (!name.is_empty() && !name.contains('/')).then(|| name.to_owned())
}

fn icon_name_for(parsed: &Hints<'_>, app_icon: &str) -> Option<String> {
    parsed
        .image_path
        .and_then(icon_name_hint)
        .or_else(|| icon_name_hint(app_icon))
        .or_else(|| parsed.desktop_entry.and_then(icon_name_hint))
}

fn action_invoked_signal(id: u32, key: &str) -> Message {
    Message::new_signal(NOTIFICATIONS_PATH, NOTIFICATIONS_INTERFACE, "ActionInvoked")
        .expect("constant notification signal identifiers are valid")
        .append2(id, key.to_owned())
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

#[cfg(test)]
mod e2e_tests;
#[cfg(test)]
mod tests;
