//! `org.kde.StatusNotifierWatcher` service on the session bus, driven by the caller's
//! `flamewm-dbus-reactor` pump. Owns no thread and no timer: all work happens in `on_ready`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use flamewm_api::FlameResult;
use flamewm_dbus_reactor::{
    ArgType, BusKind, BusPump, BusWatch, Iter, MatchCallOutcome, MatchSubscription, Message,
    MessageDisposition, MessageItem, MessageItemArray, MessageType, NameRequest, Signature,
};

use crate::icon_cache::{IconCache, IconCacheKey};
use crate::item::{ITEM_INTERFACE, IconPixmap, ItemKey, ItemProps, PropValue, parse_registration};
use crate::menu::{MenuNode, MenuValue, truncate_on_boundary};
use crate::registry::{Registration, Registry};

pub const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";
pub const WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_INTERFACE: &str = "org.freedesktop.DBus";
const NAME_OWNER_CHANGED: &str = "NameOwnerChanged";
const PROTOCOL_VERSION: i32 = 0;
/// Outstanding property/owner requests. Replies from dead peers never arrive, so this bounds them.
const MAX_PENDING: usize = 256;
/// Bounds on one `IconPixmap` property: entries per item and bytes per entry.
const MAX_PIXMAPS: usize = 8;
const MAX_PIXMAP_BYTES: usize = 256 * 256 * 4;
/// Entries inspected per `IconPixmap` reply, valid or not.
const MAX_PIXMAP_SCAN: usize = 256;
/// Byte cap on decoded item `Title`/`ToolTip` text, so repeated revisions stay cheap to clone.
const MAX_ITEM_TEXT_BYTES: usize = 8192;
/// `com.canonical.dbusmenu`, the interface an item's `Menu` object path serves.
const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
/// Nesting bound while decoding a `GetLayout` reply; `parse_layout` applies the display bound.
const MAX_LAYOUT_WIRE_DEPTH: usize = 32;
/// Total dbusmenu nodes accepted from one `GetLayout` reply, across all depths.
const MAX_LAYOUT_NODES: usize = 4096;
/// Total `a{sv}` property entries accepted from one `GetLayout` reply, across all nodes.
const MAX_LAYOUT_PROPS: usize = 32768;
/// Total text bytes retained from one `GetLayout` reply, after per-value truncation.
const MAX_LAYOUT_TEXT_BYTES: usize = 1024 * 1024;
/// Longest `IconThemePath` accepted, in bytes.
const MAX_THEME_PATH_BYTES: usize = 4096;
/// Directory levels and entries examined when looking for an `IconName` under `IconThemePath`.
const MAX_THEME_SCAN_DEPTH: usize = 4;
const MAX_THEME_SCAN_ENTRIES: usize = 2048;
/// Largest icon file taken from `IconThemePath`, in bytes. The shell decodes the file on its
/// thread, so a tray glyph larger than this is left to the standard theme.
const MAX_THEME_ICON_BYTES: u64 = 1024 * 1024;
/// Memoised theme lookups held at once, and directories one lookup may list and still be cached.
/// The cache is emptied when full, so its size is fixed whatever the items send.
const MAX_THEME_CACHE_ENTRIES: usize = 64;
const MAX_THEME_CACHE_DIRS: usize = 64;
/// Age every listed directory must reach before its walk is cached. See `ThemeIconCache::settle`.
const THEME_MTIME_SETTLE: Duration = Duration::from_secs(2);
/// How long a walk that cannot be cached (too recent, too many directories, unreadable) answers
/// for the same name, so one refresh burst walks the theme once instead of once per reply.
const THEME_UNCACHED_TTL: Duration = Duration::from_secs(1);
/// How long a request to an item may go unanswered before it is treated as failed. A hung
/// application then cannot hold its layout or refresh slot forever.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound on the watcher-name re-claim, which runs on the reactor thread after a drain. A busy bus
/// fails the claim at this bound; the takeover is then retried on the next drain.
const TAKEOVER_NAME_TIMEOUT: Duration = Duration::from_millis(250);

/// `org.kde.StatusNotifierItem` methods the tray forwards on user input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemAction {
    Activate,
    SecondaryActivate,
    ContextMenu,
}

impl ItemAction {
    const fn member(self) -> &'static str {
        match self {
            Self::Activate => "Activate",
            Self::SecondaryActivate => "SecondaryActivate",
            Self::ContextMenu => "ContextMenu",
        }
    }
}

/// Outcome of one `GetLayout` call, held until the caller takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutReply {
    Menu(MenuNode),
    /// The item returned an error or a malformed layout; callers fall back to `ContextMenu`.
    Failed,
}

/// Which `ItemProps` a `GetAll` reply may update. A `New*` signal names the one property family
/// that changed; the reply is still a full `GetAll`, but only the covered props are decoded and
/// only those fields of the cached snapshot are replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Refresh(u8);

impl Refresh {
    const ICON: Self = Self(1);
    const TOOLTIP: Self = Self(2);
    const TITLE: Self = Self(4);
    /// Every projected property: the conservative answer for signals not listed below.
    const EVERYTHING: Self = Self(8);
    const STATUS: Self = Self(16);

    /// Maps a `StatusNotifierItem` signal member to the props it can change. `NewStatus` carries
    /// only the `Status` change, so it skips the icon and theme-directory work of a full refresh.
    fn for_member(member: &str) -> Self {
        match member {
            "NewIcon" | "NewAttentionIcon" | "NewOverlayIcon" => Self::ICON,
            "NewToolTip" => Self::TOOLTIP,
            "NewTitle" => Self::TITLE,
            "NewStatus" => Self::STATUS,
            _ => Self::EVERYTHING,
        }
    }

    #[must_use]
    fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    fn is_everything(self) -> bool {
        self.0 & Self::EVERYTHING.0 != 0
    }

    /// True when a reply entry with this property name should be decoded for this refresh.
    fn covers(self, name: &str) -> bool {
        if self.is_everything() {
            return projected(name);
        }
        match name {
            "IconName"
            | "IconPixmap"
            | "AttentionIconName"
            | "AttentionIconPixmap"
            | "IconThemePath" => self.0 & Self::ICON.0 != 0,
            "ToolTip" => self.0 & Self::TOOLTIP.0 != 0,
            "Title" => self.0 & Self::TITLE.0 != 0,
            "Status" => self.0 & Self::STATUS.0 != 0,
            _ => false,
        }
    }

    /// Replaces only the fields this refresh covers, keeping every other field of `cached`.
    fn merge(self, cached: &ItemProps, fresh: ItemProps) -> ItemProps {
        if self.is_everything() {
            return fresh;
        }
        let mut merged = cached.clone();
        if self.0 & Self::ICON.0 != 0 {
            merged.icon_name = fresh.icon_name;
            merged.icon_pixmaps = fresh.icon_pixmaps;
            merged.attention_icon_name = fresh.attention_icon_name;
            merged.attention_icon_pixmaps = fresh.attention_icon_pixmaps;
        }
        if self.0 & Self::TOOLTIP.0 != 0 {
            merged.tooltip_title = fresh.tooltip_title;
        }
        if self.0 & Self::TITLE.0 != 0 {
            merged.title = fresh.title;
        }
        if self.0 & Self::STATUS.0 != 0 {
            merged.status = fresh.status;
        }
        merged
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Props(ItemKey, Refresh),
    Owner(ItemKey),
    /// `AboutToShow` sent for a layout request; its answer sends the `GetLayout` for this menu path.
    AboutToShow(ItemKey, String),
    Layout(ItemKey),
}

#[derive(Default)]
struct WatcherState {
    registry: Registry,
    pending: HashMap<u32, Pending>,
    /// When each serial in `pending` was sent. Entries outlive their replies until the next expiry
    /// sweep drops them, so the map stays bounded by the requests sent within one `REQUEST_TIMEOUT`.
    sent_at: HashMap<u32, Instant>,
    layouts: BTreeMap<ItemKey, LayoutReply>,
    iconless_reported: BTreeSet<ItemKey>,
    /// Signal-driven refreshes waiting for the end of the current bus drain. A burst of `New*`
    /// signals for one item becomes one `GetAll`, sent after every signal in the drain was seen,
    /// so its reply reflects the item's state at least as new as the last of those signals.
    dirty: BTreeMap<ItemKey, Refresh>,
    /// Items whose `GetNameOwner` was refused by a full pending table. Retried on each drain, bounded by the registry.
    owner_retry: BTreeSet<ItemKey>,
    /// Items whose last property read failed or was unreadable. Such an item never received a
    /// full snapshot, so a partial refresh (a `NewStatus` that only covers `Status`) cannot fill
    /// it in: the next signal for it is refreshed in full instead.
    needs_full: BTreeSet<ItemKey>,
    /// Single byte-bounded owner of decoded ARGB. Item snapshots keep only keys.
    icons: IconCache,
    /// Answers to `IconName` lookups under item theme directories, reused while those directories
    /// are unchanged. Animated icons send a `GetAll` per frame, so the walk must not repeat.
    theme_icons: ThemeIconCache,
    /// Rate limit for diagnostics about rejected registrations.
    rejections: RejectLog,
    /// True while another connection holds the watcher name. This process is then a host of that
    /// watcher, as Plasma's tray is when its session already has a watcher: it lists and follows
    /// the items the holder announces, and it sends no watcher signals of its own.
    foreign: bool,
    /// This process's host name, registered with the foreign watcher again on each join.
    host: String,
    /// Unique bus name of the foreign watcher, learned from `GetNameOwner`. Its signals are trusted
    /// only from this sender. `None` until the lookup is answered, and again after the holder leaves.
    foreign_owner: Option<String>,
    /// Serial of the `GetNameOwner` call that learns `foreign_owner`.
    foreign_owner_serial: Option<u32>,
    /// Serial of the `Get(RegisteredStatusNotifierItems)` call that lists the foreign items.
    foreign_items_serial: Option<u32>,
    /// Set when the foreign holder left the bus. The next drain tries to claim the name.
    takeover: bool,
}

/// Admits at most one rejection diagnostic per `INTERVAL`. The rest are counted, and the count is
/// printed with the next line, so a client that sends registrations in a loop cannot flood stderr.
#[derive(Default)]
struct RejectLog {
    last: Option<Instant>,
    suppressed: u64,
}

impl RejectLog {
    const INTERVAL: Duration = Duration::from_secs(10);

    /// `Some(n)` when a line may be written now, where `n` rejections were suppressed since the last.
    fn admit(&mut self, now: Instant) -> Option<u64> {
        if self
            .last
            .is_some_and(|last| now.duration_since(last) < Self::INTERVAL)
        {
            self.suppressed += 1;
            return None;
        }
        self.last = Some(now);
        Some(std::mem::take(&mut self.suppressed))
    }
}

/// One finished `IconName` walk under a theme directory.
struct ThemeLookup {
    /// The canonical directory the walk started from. A retargeted `IconThemePath` misses on this.
    dir: PathBuf,
    /// Each directory the walk listed, with the mtime read before its entries were.
    listed: Vec<(PathBuf, SystemTime)>,
    /// The first matching file the walk met, before the size check.
    found: Option<PathBuf>,
}

/// A walk that was not stored in [`ThemeLookup`] form, kept for [`THEME_UNCACHED_TTL`] only.
struct UncachedLookup {
    /// The canonical directory the walk started from, as for [`ThemeLookup::dir`].
    dir: PathBuf,
    at: Instant,
    found: Option<PathBuf>,
}

/// Memoised `IconName` lookups, keyed by the raw `IconThemePath` and `IconName`. A stored answer is
/// reused only while every directory its walk listed still has the mtime it had then.
struct ThemeIconCache {
    lookups: HashMap<(String, String), ThemeLookup>,
    /// Walks that could not be stored in `lookups`, reused for a short time only.
    uncached: HashMap<(String, String), UncachedLookup>,
    /// A walk is stored only when every directory it listed is at least this old. Filesystems stamp
    /// mtimes coarsely, so a change made in the same stamp as the listing would look like no change.
    settle: Duration,
}

impl Default for ThemeIconCache {
    fn default() -> Self {
        Self {
            lookups: HashMap::new(),
            uncached: HashMap::new(),
            settle: THEME_MTIME_SETTLE,
        }
    }
}

/// The pump and its state are one lifetime: `pending` is keyed by serials assigned by that
/// pump, so replacing the pump under a retained state would let a fresh serial (restarting
/// from the first value on a new connection) collide with a stale pending entry. There is
/// deliberately no reset or reconnect path here; reconnecting means dropping this watcher
/// and calling [`TrayWatcher::connect`], which starts both the pump and the state empty.
pub struct TrayWatcher {
    pump: BusPump,
    state: WatcherState,
    /// The two signal rules, queued without waiting for the daemon. Dropping them queues `RemoveMatch`.
    matches: Vec<MatchSubscription>,
}

impl TrayWatcher {
    /// Claims the watcher name and registers this process as a host. When another watcher already
    /// owns the name, this process joins it as a host instead and shows its items.
    pub fn connect() -> FlameResult<Self> {
        Self::from_pump(BusPump::connect(BusKind::Session)?)
    }

    /// [`TrayWatcher::connect`] over a session connection that is already open. The shell's
    /// reconnect opens the connection on a worker thread; the two name requests are the only
    /// round trips awaited here. The signal rules are queued, and `on_ready` checks their replies.
    pub fn from_pump(pump: BusPump) -> FlameResult<Self> {
        let host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
        match Self::claim(&pump, &host) {
            Ok((state, matches)) => Ok(Self {
                pump,
                state,
                matches,
            }),
            Err(error) => {
                // Give back what this connection claimed before it closes. The bus frees the names
                // of a closed connection too, but only after it reads the hang-up. A replacement that
                // claims at once could then find the watcher name still held and join it as a host.
                let _ = pump.release_name(WATCHER_NAME);
                let _ = pump.release_name(&host);
                Err(error)
            }
        }
    }

    /// The name claims and signal rules of [`TrayWatcher::from_pump`]. The caller keeps the
    /// connection, so it can release the claims when this fails.
    fn claim(pump: &BusPump, host: &str) -> FlameResult<(WatcherState, Vec<MatchSubscription>)> {
        // Another connection holding the name is not an error: the tray then joins that watcher
        // as a host, so items still appear (see `WatcherState::join_foreign_watcher`).
        let owns_watcher = matches!(pump.request_name(WATCHER_NAME)?, NameRequest::Owned);
        pump.own_name(host)?;
        let mut state = WatcherState {
            host: host.to_owned(),
            ..WatcherState::default()
        };
        // The host name is ours, so this cannot exceed capacity on an empty registry.
        let _ = state.registry.add_host(host);
        let mut rules = vec![
            "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg2=''",
            "type='signal',interface='org.kde.StatusNotifierItem'",
        ];
        if !owns_watcher {
            rules.push("type='signal',interface='org.kde.StatusNotifierWatcher'");
        }
        let matches = rules
            .into_iter()
            .map(|rule| pump.add_match(rule))
            .collect::<FlameResult<Vec<_>>>()?;
        if !owns_watcher {
            state.join_foreign_watcher(pump)?;
            eprintln!(
                "flamewm-tray: StatusNotifier watcher name is held by another process; showing its items as a host"
            );
        }
        Ok((state, matches))
    }

    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.pump.watch_or_quiet()
    }

    /// Drains pending bus traffic. Returns the number of messages visited.
    pub fn on_ready(&mut self) -> FlameResult<usize> {
        let Self {
            pump,
            state,
            matches,
        } = self;
        let visited = pump.on_ready(|message| state.handle(pump, message));
        state.take_over_if_vacant(pump);
        state.expire_pending(pump, Instant::now());
        // Sent once per item after the whole drain, even when the drain itself reported an error.
        state.flush_dirty(pump);
        let visited = visited?;
        match_acks(matches, Instant::now())?;
        Ok(visited)
    }

    /// Earliest instant an in-flight request times out, or `None` when none is pending. The shell
    /// arms a one-shot wake for it and calls [`Self::expire_timeouts`] when the wake fires.
    #[must_use]
    pub fn next_expiry(&self) -> Option<Instant> {
        self.state.next_expiry()
    }

    /// Settles the requests that timed out with no bus traffic, then sends what they left queued
    /// (an owner lookup that is retried). Same order as the tail of [`Self::on_ready`].
    pub fn expire_timeouts(&mut self) {
        let Self { pump, state, .. } = self;
        state.expire_pending(pump, Instant::now());
        state.flush_dirty(pump);
    }

    /// Gives up the watcher and host names this connection claimed. A replacement connection calls
    /// it on the old watcher before its own claim: while the old connection still holds the watcher
    /// name, the new claim is refused and the replacement joins the dead watcher as a host.
    pub fn release_names(&self) -> FlameResult<()> {
        let watcher = self.pump.release_name(WATCHER_NAME);
        let host = self.pump.release_name(&self.state.host);
        watcher.and(host)
    }

    /// Current items in key order with their reduced properties.
    #[must_use]
    pub fn entries(&self) -> Vec<(ItemKey, ItemProps)> {
        self.state
            .registry
            .items()
            .map(|(key, item)| (key.clone(), item.props.clone()))
            .collect()
    }

    /// Borrows the decoded ARGB for a key held by an [`ItemProps`] snapshot. The
    /// cache is the single bounded owner; a miss means the entry was LRU-evicted.
    #[must_use]
    pub fn cached_pixmap(&self, key: &IconCacheKey) -> Option<&IconPixmap> {
        self.state.icons.peek(key)
    }

    /// Changes whenever the item set or an item's props change.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.state.registry.revision()
    }

    /// Starts a dbusmenu layout read for the item's menu object: `AboutToShow(0)` first, so the
    /// application refreshes its entries, then `GetLayout` once that call has been answered (or
    /// has failed, since `AboutToShow` is optional). The reply arrives through `on_ready`; collect
    /// it with `take_layout`. A new request drops any earlier reply.
    pub fn request_layout(&mut self, key: &ItemKey, menu_path: &str) -> FlameResult<()> {
        let call =
            Message::new_method_call(key.service(), menu_path, MENU_INTERFACE, "AboutToShow")
                .map_err(|error| {
                    flamewm_api::FlameError::new(flamewm_api::ErrorCode::InvalidArgument, error)
                })?
                .append1(0i32);
        let serial = self.pump.send(call)?;
        self.state.begin_layout(key, menu_path, serial);
        Ok(())
    }

    /// Takes the reply to the last `request_layout` for this item, if it has arrived.
    pub fn take_layout(&mut self, key: &ItemKey) -> Option<LayoutReply> {
        // A menu the application never answers reads as `Failed` once its request times out.
        let Self { pump, state, .. } = self;
        state.expire_pending(pump, Instant::now());
        state.layouts.remove(key)
    }

    /// Gives up on this item's layout: drops its pending request and any reply, so a late
    /// answer is discarded instead of retained.
    pub fn cancel_layout(&mut self, key: &ItemKey) {
        self.state.cancel_layout(key);
    }

    /// Reports a click on dbusmenu entry `id` (`Event(id, "clicked", 0, time)`).
    pub fn send_menu_event(&self, key: &ItemKey, menu_path: &str, id: i32) -> FlameResult<()> {
        let timestamp = flamewm_api::clock::unix_seconds() as u32;
        let mut call = Message::new_method_call(key.service(), menu_path, MENU_INTERFACE, "Event")
            .map_err(|error| {
                flamewm_api::FlameError::new(flamewm_api::ErrorCode::InvalidArgument, error)
            })?;
        call.append_items(&[
            MessageItem::Int32(id),
            MessageItem::Str("clicked".to_owned()),
            MessageItem::Variant(Box::new(MessageItem::Int32(0))),
            MessageItem::UInt32(timestamp),
        ]);
        self.pump.send(call).map(|_| ())
    }

    /// Fire-and-forget method call on an item at the given screen position. The reply, if any,
    /// is ignored; no thread or timer is involved.
    pub fn invoke(&self, key: &ItemKey, action: ItemAction, x: i32, y: i32) -> FlameResult<()> {
        let call =
            Message::new_method_call(key.service(), key.path(), ITEM_INTERFACE, action.member())
                .map_err(|error| {
                    flamewm_api::FlameError::new(flamewm_api::ErrorCode::InvalidArgument, error)
                })?
                .append2(x, y);
        self.pump.send(call).map(|_| ())
    }

    /// Forwards one wheel step as `Scroll(delta, "vertical")`. `delta` is `-1` for a step up and
    /// `1` for a step down, the freedesktop convention where positive means down or right.
    pub fn scroll(&self, key: &ItemKey, delta: i32) -> FlameResult<()> {
        let call = Message::new_method_call(key.service(), key.path(), ITEM_INTERFACE, "Scroll")
            .map_err(|error| {
                flamewm_api::FlameError::new(flamewm_api::ErrorCode::InvalidArgument, error)
            })?
            .append2(delta, "vertical".to_owned());
        self.pump.send(call).map(|_| ())
    }
}

/// What a foreign watcher's signal asks this tray to do with one item.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ForeignChange {
    Added(ItemKey),
    Removed(ItemKey),
}

/// Reads a `StatusNotifierWatcher` item signal (`StatusNotifierItemRegistered` or
/// `StatusNotifierItemUnregistered`) into the registry change it announces. A malformed argument
/// or another member yields `None`.
fn foreign_change(member: &str, argument: &str) -> Option<ForeignChange> {
    let key = parse_registration(argument, None).ok()?;
    match member {
        "StatusNotifierItemRegistered" => Some(ForeignChange::Added(key)),
        "StatusNotifierItemUnregistered" => Some(ForeignChange::Removed(key)),
        _ => None,
    }
}

/// Registers one item a foreign watcher announced or listed, owned by its service name so that
/// the item's `NameOwnerChanged` removes it like an item registered here. Returns `true` when the
/// item is new, so the caller refreshes its props.
fn adopt_foreign_item(registry: &mut Registry, key: &ItemKey) -> bool {
    registry.register_item_from(key.clone(), key.service()) == Ok(Registration::Added)
}

/// Adopts every well-formed item a foreign watcher listed and returns the keys that were new.
/// Malformed entries are skipped; a full registry stops adding.
fn adopt_foreign_items(registry: &mut Registry, entries: &[String]) -> Vec<ItemKey> {
    entries
        .iter()
        .filter_map(|entry| parse_registration(entry, None).ok())
        .filter(|key| adopt_foreign_item(registry, key))
        .collect()
}

/// The item strings of a `RegisteredStatusNotifierItems` reply (`as`, possibly inside a variant).
/// Any other shape yields an empty list.
fn foreign_registered_items(message: &Message) -> Vec<String> {
    let items = message.get_items();
    let [item] = items.as_slice() else {
        return Vec::new();
    };
    match unwrap_variant(item) {
        MessageItem::Array(array) => array
            .iter()
            .filter_map(|entry| match entry {
                MessageItem::Str(value) => Some(value.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

impl WatcherState {
    fn handle(&mut self, pump: &BusPump, message: &Message) -> MessageDisposition {
        match message.msg_type() {
            MessageType::MethodCall => self.method_call(pump, message),
            MessageType::MethodReturn => {
                self.method_return(pump, message);
                MessageDisposition::Handled
            }
            MessageType::Error => {
                self.method_error(pump, message);
                MessageDisposition::Handled
            }
            MessageType::Signal => self.signal(pump, message),
        }
    }

    fn method_call(&mut self, pump: &BusPump, message: &Message) -> MessageDisposition {
        if message.path().is_none_or(|path| path != WATCHER_PATH) {
            return MessageDisposition::Unhandled;
        }
        let interface = message.interface();
        let member = message.member();
        match (interface.as_deref(), member.as_deref()) {
            (Some(WATCHER_INTERFACE), Some("RegisterStatusNotifierItem")) => {
                self.register_item(pump, message)
            }
            (Some(WATCHER_INTERFACE), Some("RegisterStatusNotifierHost")) => {
                self.register_host(pump, message)
            }
            (Some(PROPERTIES_INTERFACE), Some("Get")) => get_property(&self.registry, message),
            (Some(PROPERTIES_INTERFACE), Some("GetAll")) => get_all(&self.registry, message),
            _ => MessageDisposition::Unhandled,
        }
    }

    /// Writes one rejection diagnostic unless the rate limit holds it back. The message is built
    /// only when a line is written.
    fn log_rejection(&mut self, describe: impl FnOnce() -> String) {
        let Some(suppressed) = self.rejections.admit(Instant::now()) else {
            return;
        };
        if suppressed > 0 {
            eprintln!("flamewm-tray: {suppressed} earlier registration rejections suppressed");
        }
        eprintln!("{}", describe());
    }

    fn register_item(&mut self, pump: &BusPump, message: &Message) -> MessageDisposition {
        let Some(argument) = single_string(message) else {
            self.log_rejection(|| {
                "flamewm-tray: skip StatusNotifierItem registration: expected one string argument"
                    .to_owned()
            });
            return MessageDisposition::Unhandled;
        };
        let sender = message.sender();
        let Ok(key) = parse_registration(&argument, sender.as_deref()) else {
            self.log_rejection(|| {
                format!(
                    "flamewm-tray: skip malformed StatusNotifierItem registration {argument:?} from {sender:?}"
                )
            });
            return MessageDisposition::Unhandled;
        };
        let registrant = sender.as_deref().unwrap_or_default();
        match self.registry.register_item_from(key.clone(), registrant) {
            Ok(Registration::Added) => {
                self.announce(
                    pump,
                    "StatusNotifierItemRegistered",
                    Some(&key.registry_string()),
                );
                self.refresh_registered(pump, &key);
            }
            // A well-known name can be re-claimed by a new process before the old owner's
            // `NameOwnerChanged` is seen, and that process registers again. Re-read the owner and
            // the props so the entry follows the current process, not the recorded one.
            Ok(Registration::Known) if !key.service().starts_with(':') => {
                self.refresh_registered(pump, &key);
            }
            Ok(Registration::Known) => {}
            Err(_) => {
                self.log_rejection(|| {
                    format!(
                        "flamewm-tray: skip StatusNotifierItem {}: item registry full or sender {registrant:?} at its item limit",
                        key.registry_string()
                    )
                });
                return MessageDisposition::Unhandled;
            }
        }
        MessageDisposition::Reply(message.method_return())
    }

    /// Re-reads an item's owner (well-known names only) and every property. A request the pending
    /// table refuses is kept for the next drain instead of dropped.
    fn refresh_registered(&mut self, pump: &BusPump, key: &ItemKey) {
        if !key.service().starts_with(':') && !self.request_owner(pump, key) {
            // Pending table full: retry on the next drain so the well-known name still resolves.
            self.owner_retry.insert(key.clone());
        }
        if !self.request_props(pump, key, Refresh::EVERYTHING) {
            // Pending table full: retry on the next drain instead of leaving the item blank
            // until its first signal.
            self.mark_dirty(key.clone(), Refresh::EVERYTHING);
        }
    }

    fn register_host(&mut self, pump: &BusPump, message: &Message) -> MessageDisposition {
        let Some(argument) = single_string(message) else {
            self.log_rejection(|| {
                "flamewm-tray: skip StatusNotifierHost registration: expected one string argument"
                    .to_owned()
            });
            return MessageDisposition::Unhandled;
        };
        match self.registry.add_host(&argument) {
            Ok(Registration::Added) => self.announce(pump, "StatusNotifierHostRegistered", None),
            Ok(Registration::Known) => {}
            Err(_) => {
                self.log_rejection(|| {
                    format!(
                        "flamewm-tray: skip StatusNotifierHost {argument}: host registry full or invalid name"
                    )
                });
                return MessageDisposition::Unhandled;
            }
        }
        MessageDisposition::Reply(message.method_return())
    }

    fn method_return(&mut self, pump: &BusPump, message: &Message) {
        let Some(serial) = message.get_reply_serial() else {
            return;
        };
        // Joins a foreign watcher. These calls are not `Pending` requests: a late or missing answer
        // only leaves the foreign item list short, and the watcher's own signals still arrive.
        if self.foreign_owner_serial == Some(serial) {
            self.foreign_owner_serial = None;
            self.foreign_owner = single_string(message);
            return;
        }
        if self.foreign_items_serial == Some(serial) {
            self.foreign_items_serial = None;
            let entries = foreign_registered_items(message);
            for key in adopt_foreign_items(&mut self.registry, &entries) {
                self.refresh_registered(pump, &key);
            }
            return;
        }
        self.sent_at.remove(&serial);
        match self.pending.remove(&serial) {
            Some(Pending::Props(key, refresh)) => {
                // Lazy walk: entries outside `refresh` are stepped over undecoded, so a title or
                // tooltip refresh never materialises the item's IconPixmap bytes.
                if let Some(mut props) = props_from_reply(message, refresh) {
                    // Only a full snapshot clears the mark. An earlier partial request can still be
                    // answered after a later full request failed, and that partial reply does not
                    // restore the props the failure left out.
                    if refresh.is_everything() {
                        self.needs_full.remove(&key);
                    }
                    let theme_root = match props.remove("IconThemePath") {
                        Some(PropValue::Str(root)) => root,
                        _ => String::new(),
                    };
                    // Feed decoded ARGB into the one bounded cache before the snapshot
                    // reduces it to keys, so item clones cannot grow icon RAM. Each key is
                    // computed once and the buffer is moved into the cache, not hashed and
                    // cloned a second time by the snapshot projection below.
                    // Icons that live snapshots show stay pinned while this reply is admitted, and
                    // so do the keys admitted earlier in the reply: an eviction may only take an
                    // unpinned entry. This item's own old keys are not pinned, since it replaces them.
                    let mut pinned = self.live_icons(Some(&key));
                    let icon_pixmaps = self.admit_pixmaps(props.remove("IconPixmap"), &mut pinned);
                    let attention_icon_pixmaps =
                        self.admit_pixmaps(props.remove("AttentionIconPixmap"), &mut pinned);
                    let mut fresh = crate::item::ItemProps::from_owned_props(props);
                    fresh.icon_pixmaps = icon_pixmaps;
                    fresh.attention_icon_pixmaps = attention_icon_pixmaps;
                    // An icon found under the item's own theme directory is handed to the shell as
                    // an absolute path, which the icon resolver loads directly; otherwise the name
                    // stays a theme name and the standard theme answers it.
                    if let Some(path) = self.theme_icons.resolve(&theme_root, &fresh.icon_name) {
                        fresh.icon_name = path;
                    }
                    if let Some(path) = self
                        .theme_icons
                        .resolve(&theme_root, &fresh.attention_icon_name)
                    {
                        fresh.attention_icon_name = path;
                    }
                    // Non-icon refreshes never decode IconPixmap, so the cached keys survive.
                    let item = match self.registry.get(&key) {
                        Some(state) => refresh.merge(&state.props, fresh),
                        None => fresh,
                    };
                    if item.icon_name.is_empty()
                        && item.icon_pixmaps.is_empty()
                        && self.iconless_reported.insert(key.clone())
                    {
                        eprintln!(
                            "flamewm-tray: item {} has no icon; using the fallback glyph",
                            item.id
                        );
                    }
                    self.registry.set_props(&key, item);
                    // The snapshot now holds the new keys (or none, if the item vanished), so
                    // pruning here drops the replaced icons while keeping every key any item
                    // still references.
                    self.prune_icons();
                } else {
                    self.needs_full.insert(key);
                }
            }
            Some(Pending::Owner(key)) => {
                let items = message.get_items();
                match items.as_slice() {
                    [MessageItem::Str(owner)] => {
                        self.registry.set_owner(&key, owner);
                    }
                    // A reply that is not one owner name leaves the item ownerless, which no bus
                    // event can clear: drop it as a failed lookup does.
                    _ => self.forget_item(pump, &key),
                }
            }
            Some(Pending::Layout(key)) => {
                let reply =
                    layout_from_wire(message).map_or(LayoutReply::Failed, LayoutReply::Menu);
                self.layouts.insert(key, reply);
            }
            // The `needUpdate` answer needs no handling: the layout is read either way.
            Some(Pending::AboutToShow(key, menu_path)) => self.fetch_layout(pump, key, &menu_path),
            None => {}
        }
    }

    fn method_error(&mut self, pump: &BusPump, message: &Message) {
        let Some(serial) = message.get_reply_serial() else {
            return;
        };
        self.sent_at.remove(&serial);
        if let Some(pending) = self.pending.remove(&serial) {
            self.failed(pump, pending);
        }
    }

    /// Settles a request that failed, whether the bus answered with an error or it timed out.
    /// Props keep the item's last good state. A failed layout is answered as Failed instead of left
    /// pending. A failed `AboutToShow` is optional in dbusmenu, so the layout is still read. A failed
    /// owner lookup means a well-known name with no owner: such an item can never be removed by a
    /// bus event, so it is dropped.
    fn failed(&mut self, pump: &BusPump, pending: Pending) {
        match pending {
            Pending::Layout(key) => {
                self.layouts.insert(key, LayoutReply::Failed);
            }
            Pending::AboutToShow(key, menu_path) => self.fetch_layout(pump, key, &menu_path),
            Pending::Owner(key) => self.forget_item(pump, &key),
            // The last good props stay, but the item is refreshed in full on its next signal.
            Pending::Props(key, _) => {
                self.needs_full.insert(key);
            }
        }
    }

    /// Settles every request unanswered for longer than `REQUEST_TIMEOUT`. An owner lookup is not
    /// given up on: it is asked again on the next drain, since a slow daemon may still answer.
    fn expire_pending(&mut self, pump: &BusPump, now: Instant) {
        for pending in self.take_expired(now) {
            match pending {
                Pending::Owner(key) => {
                    self.owner_retry.insert(key);
                }
                pending => self.failed(pump, pending),
            }
        }
    }

    /// Removes every request sent at least `REQUEST_TIMEOUT` before `now` and returns the ones still
    /// unanswered. Replies already handled leave only a stale `sent_at` entry, which is dropped here.
    fn take_expired(&mut self, now: Instant) -> Vec<Pending> {
        let overdue: Vec<u32> = self
            .sent_at
            .iter()
            .filter(|(_, sent)| now.saturating_duration_since(**sent) >= REQUEST_TIMEOUT)
            .map(|(serial, _)| *serial)
            .collect();
        overdue
            .into_iter()
            .filter_map(|serial| {
                self.sent_at.remove(&serial);
                self.pending.remove(&serial)
            })
            .collect()
    }

    /// Earliest timeout among requests still in flight. A reply that already settled its request
    /// leaves only a stale `sent_at` entry, which is skipped here and dropped by `take_expired`.
    fn next_expiry(&self) -> Option<Instant> {
        self.sent_at
            .iter()
            .filter(|&(serial, _)| self.pending.contains_key(serial))
            .filter_map(|(_, sent)| sent.checked_add(REQUEST_TIMEOUT))
            .min()
    }

    /// Records `pending` as sent under `serial`, so `take_expired` can time it out.
    fn track(&mut self, serial: u32, pending: Pending) {
        self.sent_at.insert(serial, Instant::now());
        self.pending.insert(serial, pending);
    }

    /// Sends the `GetLayout` that follows an `AboutToShow`. Only the current request reaches here:
    /// a superseding or cancelled request has already removed its `AboutToShow` entry.
    fn fetch_layout(&mut self, pump: &BusPump, key: ItemKey, menu_path: &str) {
        match send_get_layout(pump, &key, menu_path) {
            Some(serial) => self.track(serial, Pending::Layout(key)),
            None => {
                self.layouts.insert(key, LayoutReply::Failed);
            }
        }
    }

    /// Removes an item the bus cannot keep, and reports it unregistered like any other removal.
    fn forget_item(&mut self, pump: &BusPump, key: &ItemKey) {
        if self.registry.remove_item(key) {
            self.announce(
                pump,
                "StatusNotifierItemUnregistered",
                Some(&key.registry_string()),
            );
        }
        self.drop_stale_state();
    }

    /// Drops per-item bookkeeping for items no longer registered, then the icons nothing still
    /// references.
    fn drop_stale_state(&mut self) {
        let registry = &self.registry;
        self.pending
            .retain(|_, pending| registry.get(pending.key()).is_some());
        self.layouts.retain(|key, _| registry.get(key).is_some());
        self.iconless_reported
            .retain(|key| registry.get(key).is_some());
        self.owner_retry.retain(|key| registry.get(key).is_some());
        self.needs_full.retain(|key| registry.get(key).is_some());
        self.prune_icons();
    }

    /// Emits a watcher signal only when this process owns the watcher. A host of a foreign
    /// watcher must not claim that the watcher's registry changed.
    fn announce(&self, pump: &BusPump, member: &str, argument: Option<&str>) {
        if !self.foreign {
            emit(pump, member, argument);
        }
    }

    /// Joins a watcher another process holds: registers this host with it, learns its unique
    /// name, and lists the items it tracks. The two replies arrive through `method_return`, and
    /// the holder's own signals keep the list current after that.
    fn join_foreign_watcher(&mut self, pump: &BusPump) -> FlameResult<()> {
        self.foreign = true;
        let register = Message::new_method_call(
            WATCHER_NAME,
            WATCHER_PATH,
            WATCHER_INTERFACE,
            "RegisterStatusNotifierHost",
        )
        .map_err(|error| {
            flamewm_api::FlameError::new(flamewm_api::ErrorCode::InvalidArgument, error)
        })?
        .append1(self.host.clone());
        pump.send(register)?;
        let owner =
            Message::new_method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "GetNameOwner")
                .map_err(|error| {
                    flamewm_api::FlameError::new(flamewm_api::ErrorCode::InvalidArgument, error)
                })?
                .append1(WATCHER_NAME.to_owned());
        self.foreign_owner_serial = Some(pump.send(owner)?);
        let items =
            Message::new_method_call(WATCHER_NAME, WATCHER_PATH, PROPERTIES_INTERFACE, "Get")
                .map_err(|error| {
                    flamewm_api::FlameError::new(flamewm_api::ErrorCode::InvalidArgument, error)
                })?
                .append2(
                    WATCHER_INTERFACE.to_owned(),
                    "RegisteredStatusNotifierItems".to_owned(),
                );
        self.foreign_items_serial = Some(pump.send(items)?);
        Ok(())
    }

    /// Claims the watcher name again once its foreign holder has left. If a new process took the
    /// name first, this host joins that one instead. A failed call or join is retried on the next
    /// drain: until a new owner is learned, the host's item signals are ignored, so it must not
    /// stay joined to a holder that has already left.
    fn take_over_if_vacant(&mut self, pump: &BusPump) {
        if !self.takeover {
            return;
        }
        self.takeover = false;
        match pump.request_name_within(WATCHER_NAME, TAKEOVER_NAME_TIMEOUT) {
            Ok(NameRequest::Owned) => {
                self.foreign = false;
                self.foreign_owner = None;
                self.foreign_owner_serial = None;
                self.foreign_items_serial = None;
                eprintln!(
                    "flamewm-tray: StatusNotifier watcher name is free again; this tray serves it"
                );
            }
            Ok(NameRequest::Taken(_)) => {
                if self.join_foreign_watcher(pump).is_err() {
                    self.takeover = true;
                }
            }
            Err(_) => self.takeover = true,
        }
    }

    fn signal(&mut self, pump: &BusPump, message: &Message) -> MessageDisposition {
        let interface = message.interface();
        let member = message.member();
        if is_daemon_name_owner_change(message) {
            self.name_owner_changed(pump, message);
            return MessageDisposition::Handled;
        }
        // While another process holds the watcher, its item signals are the registry changes to
        // follow. Only signals from the recorded holder count: any client can send a signal.
        if self.foreign
            && interface.as_deref() == Some(WATCHER_INTERFACE)
            && self.foreign_owner.is_some()
            && message.sender().as_deref() == self.foreign_owner.as_deref()
        {
            if let Some(argument) = single_string(message) {
                match foreign_change(member.as_deref().unwrap_or_default(), &argument) {
                    Some(ForeignChange::Added(key)) => {
                        if adopt_foreign_item(&mut self.registry, &key) {
                            self.refresh_registered(pump, &key);
                        }
                    }
                    Some(ForeignChange::Removed(key)) => self.forget_item(pump, &key),
                    None => {}
                }
            }
            return MessageDisposition::Handled;
        }
        if interface.as_deref() == Some(ITEM_INTERFACE)
            && member
                .as_deref()
                .is_some_and(|member| member.starts_with("New"))
        {
            let refresh = Refresh::for_member(member.as_deref().unwrap_or_default());
            let sender = message.sender();
            let path = message.path();
            for key in self.registry.keys_for_sender(
                sender.as_deref().unwrap_or_default(),
                path.as_deref().unwrap_or_default(),
            ) {
                self.mark_dirty(key, refresh);
            }
            return MessageDisposition::Handled;
        }
        MessageDisposition::Unhandled
    }

    fn name_owner_changed(&mut self, pump: &BusPump, message: &Message) {
        let items = message.get_items();
        let [MessageItem::Str(name), _old, MessageItem::Str(new_owner)] = items.as_slice() else {
            return;
        };
        if !new_owner.is_empty() {
            return;
        }
        // The holder of a foreign watcher left: its items stay listed until the item itself or
        // its own signals say otherwise, and this host tries to claim the name on the next drain.
        if self.foreign
            && (name.as_str() == WATCHER_NAME
                || self.foreign_owner.as_deref() == Some(name.as_str()))
        {
            self.foreign_owner = None;
            self.takeover = true;
        }
        // The bus broadcasts every name change, and nearly all are unrelated clients. Only a
        // removal has state to drop, so anything else stops before the per-item sweep.
        let gone = self.registry.remove_for_name(name);
        let host_gone = self.registry.remove_host(name);
        if gone.is_empty() && !host_gone {
            return;
        }
        for key in &gone {
            self.announce(
                pump,
                "StatusNotifierItemUnregistered",
                Some(&key.registry_string()),
            );
        }
        if host_gone {
            self.announce(pump, "StatusNotifierHostUnregistered", None);
        }
        self.drop_stale_state();
    }

    /// Drops cached icons no registered item's snapshot references. Content keys are shared by
    /// items with identical pixmaps, so the live set is the union over every item: a key stays
    /// while at least one owner holds it, and only fully unreferenced entries are released.
    fn prune_icons(&mut self) {
        let live = self.live_icons(None);
        self.icons.retain_keys(&live);
    }

    /// Keys referenced by the registered items' snapshots, leaving out `except` when given. The
    /// union covers every owner, so a content key shared by several items stays live while any
    /// item holds it.
    fn live_icons(&self, except: Option<&ItemKey>) -> BTreeSet<IconCacheKey> {
        self.registry
            .items()
            .filter(|(key, _)| except != Some(*key))
            .flat_map(|(_, item)| {
                item.props
                    .icon_pixmaps
                    .iter()
                    .chain(&item.props.attention_icon_pixmaps)
                    .copied()
            })
            .collect()
    }

    /// Admits one decoded `IconPixmap`-family property into the bounded cache and returns its keys.
    /// Every admitted key joins `pinned`, so later admissions in the same reply cannot evict it.
    fn admit_pixmaps(
        &mut self,
        value: Option<PropValue>,
        pinned: &mut BTreeSet<IconCacheKey>,
    ) -> Vec<IconCacheKey> {
        match value {
            Some(PropValue::Pixmaps(pixmaps)) => pixmaps
                .into_iter()
                .map(|pixmap| {
                    let key = self.icons.admit_owned(pixmap, pinned);
                    pinned.insert(key);
                    key
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// An item without a full snapshot only ever gets a full refresh, whichever path asks for one.
    fn effective_refresh(&self, key: &ItemKey, refresh: Refresh) -> Refresh {
        if self.needs_full.contains(key) {
            Refresh::EVERYTHING
        } else {
            refresh
        }
    }

    /// Queues a signal-driven refresh. Repeated signals for one item union their refreshes.
    fn mark_dirty(&mut self, key: ItemKey, refresh: Refresh) {
        let refresh = self.effective_refresh(&key, refresh);
        self.dirty
            .entry(key)
            .and_modify(|held| *held = held.union(refresh))
            .or_insert(refresh);
    }

    /// Sends one `GetAll` per dirty item still registered. Items removed during the drain are skipped.
    fn flush_dirty(&mut self, pump: &BusPump) {
        if !self.owner_retry.is_empty() {
            for key in std::mem::take(&mut self.owner_retry) {
                if self.registry.get(&key).is_some() && !self.request_owner(pump, &key) {
                    self.owner_retry.insert(key);
                }
            }
        }
        if self.dirty.is_empty() {
            return;
        }
        for (key, refresh) in std::mem::take(&mut self.dirty) {
            if self.registry.get(&key).is_some() && !self.request_props(pump, &key, refresh) {
                // The pending table is full: keep the refresh for the next drain instead of
                // losing it, so a stale icon or title is not left behind.
                self.mark_dirty(key, refresh);
            }
        }
    }

    /// `false` when nothing was sent (see [`WatcherState::request`]).
    fn request_owner(&mut self, pump: &BusPump, key: &ItemKey) -> bool {
        self.request(
            pump,
            Pending::Owner(key.clone()),
            |service| {
                Message::new_method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "GetNameOwner")
                    .map(|call| call.append1(service.to_owned()))
            },
            key.service(),
        )
    }

    /// `false` when nothing was sent (see [`WatcherState::request`]).
    fn request_props(&mut self, pump: &BusPump, key: &ItemKey, refresh: Refresh) -> bool {
        // A failure can land after a signal's `mark_dirty` but before the flush of the same drain,
        // so the full-refresh rule is applied here too, where every `GetAll` is built.
        let refresh = self.effective_refresh(key, refresh);
        // The outstanding request for this item is superseded below, so its refresh folds into
        // the new one: a title change must not be lost behind an icon change.
        let refresh = self
            .pending
            .values()
            .fold(refresh, |acc, pending| match pending {
                Pending::Props(existing, held) if existing == key => acc.union(*held),
                _ => acc,
            });
        self.request(
            pump,
            Pending::Props(key.clone(), refresh),
            |service| {
                Message::new_method_call(service, key.path(), PROPERTIES_INTERFACE, "GetAll")
                    .map(|call| call.append1(ITEM_INTERFACE.to_owned()))
            },
            key.service(),
        )
    }

    /// `false` when nothing was sent: the pending table is full and this request would add a new
    /// slot, or libdbus refused the send. A build failure is permanent and still counts as handled.
    fn request(
        &mut self,
        pump: &BusPump,
        pending: Pending,
        build: impl FnOnce(&str) -> Result<Message, String>,
        service: &str,
    ) -> bool {
        // A request that replaces its own slot does not grow the table, so a full table must not
        // refuse the one item that already holds a slot.
        if self.pending.len() >= MAX_PENDING
            && !self
                .pending
                .values()
                .any(|existing| existing.same_slot(&pending))
        {
            return false;
        }
        let Ok(call) = build(service) else {
            return true;
        };
        // A refused send left nothing outstanding, so it reports "not sent" and the caller keeps
        // its refresh or owner lookup for the next drain instead of dropping it.
        let Ok(serial) = pump.send(call) else {
            return false;
        };
        // One outstanding request per (kind, item): a chatty item that re-announces itself or
        // never answers must not consume the shared pending budget and starve other items.
        self.pending
            .retain(|_, existing| !existing.same_slot(&pending));
        self.track(serial, pending);
        true
    }
}

impl WatcherState {
    /// Records the one outstanding layout request, which starts with its `AboutToShow` at `serial`.
    /// Any other item's layout request and retained layout reply are superseded, so at most one
    /// `MenuNode` tree is held at a time. Property refreshes in flight are left alone.
    fn begin_layout(&mut self, key: &ItemKey, menu_path: &str, serial: u32) {
        self.layouts.clear();
        self.pending
            .retain(|_, pending| !matches!(pending, Pending::Layout(_) | Pending::AboutToShow(..)));
        self.track(
            serial,
            Pending::AboutToShow(key.clone(), menu_path.to_owned()),
        );
    }

    fn cancel_layout(&mut self, key: &ItemKey) {
        // Removing the pending entry discards the late reply: `method_return` finds no
        // entry for its serial and `method_error` matches no layout request. Serials are
        // assigned monotonically per connection and this state never outlives its pump,
        // so the cancelled serial cannot be reused by a later request before wrapping.
        self.layouts.remove(key);
        self.pending.retain(|_, pending| {
            !matches!(
                pending,
                Pending::Layout(existing) | Pending::AboutToShow(existing, _) if existing == key
            )
        });
    }
}

impl Pending {
    fn key(&self) -> &ItemKey {
        match self {
            Self::Props(key, _)
            | Self::Owner(key)
            | Self::Layout(key)
            | Self::AboutToShow(key, _) => key,
        }
    }

    /// Same request kind for the same item: a new one replaces the outstanding one.
    fn same_slot(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Props(a, _), Self::Props(b, _))
            | (Self::Owner(a), Self::Owner(b))
            | (Self::Layout(a), Self::Layout(b)) => a == b,
            _ => false,
        }
    }
}

/// Sends the dbusmenu `GetLayout` for `menu_path`; `None` when the call could not be sent.
fn send_get_layout(pump: &BusPump, key: &ItemKey, menu_path: &str) -> Option<u32> {
    let call = Message::new_method_call(key.service(), menu_path, MENU_INTERFACE, "GetLayout")
        .ok()?
        .append3(0i32, -1i32, Vec::<String>::new());
    pump.send(call).ok()
}

/// A `v s` value read from the wire. The text is truncated before it is copied, so a hostile
/// oversized string costs at most [`MAX_ITEM_TEXT_BYTES`]. `None` for any other type.
fn text_from_wire(entry: &mut Iter<'_>) -> Option<String> {
    let mut variant = entry.recurse(ArgType::Variant)?;
    if !matches!(variant.arg_type(), ArgType::String) {
        return None;
    }
    let text = variant.get::<&str>()?;
    Some(truncate_on_boundary(text, MAX_ITEM_TEXT_BYTES).to_owned())
}

/// Wire form of the `ToolTip` title, `v (sa(iiay)ss)`: element 2 is kept, and the icon name and
/// the `a(iiay)` icons are stepped over without being decoded.
fn tooltip_title_from_wire(entry: &mut Iter<'_>) -> Option<String> {
    let mut fields = entry.recurse(ArgType::Variant)?.recurse(ArgType::Struct)?;
    fields.next();
    fields.next();
    let title = fields.get::<&str>()?;
    Some(truncate_on_boundary(title, MAX_ITEM_TEXT_BYTES).to_owned())
}

/// Wire form of [`menu_props`]: walks the `a{sv}` and keeps the `s`/`b`/`i` values the menu reducer
/// reads. Every other value, including the `ay` icon data, is stepped over undecoded.
fn menu_props_from_wire(
    fields: &mut Iter<'_>,
    budget: &mut LayoutBudget,
) -> Option<BTreeMap<String, MenuValue>> {
    let mut dict = fields.recurse(ArgType::Array)?;
    let mut props = BTreeMap::new();
    while matches!(dict.arg_type(), ArgType::DictEntry) {
        // Every entry is charged, kept or not, so a reply with endless ignored entries still stops.
        if budget.props == 0 {
            return None;
        }
        budget.props -= 1;
        let mut entry = dict.recurse(ArgType::DictEntry)?;
        let name = entry.get::<&str>();
        entry.next();
        if let (Some(name), Some(value)) = (name, menu_value_from_wire(&mut entry, budget)) {
            props.insert(name.to_owned(), value);
        }
        dict.next();
    }
    Some(props)
}

/// One `a{sv}` value of a menu node, or `None` for a type the menu reducer does not read or a
/// string that does not fit the reply's text budget.
fn menu_value_from_wire(entry: &mut Iter<'_>, budget: &mut LayoutBudget) -> Option<MenuValue> {
    let mut variant = entry.recurse(ArgType::Variant)?;
    match variant.arg_type() {
        ArgType::String => {
            let text = truncate_on_boundary(variant.get::<&str>()?, MAX_ITEM_TEXT_BYTES);
            if text.len() > budget.text_bytes {
                return None;
            }
            budget.text_bytes -= text.len();
            Some(MenuValue::Str(text.to_owned()))
        }
        ArgType::Boolean => variant.get::<bool>().map(MenuValue::Bool),
        ArgType::Int32 => variant.get::<i32>().map(MenuValue::Int),
        _ => None,
    }
}

/// What one `GetLayout` reply may still spend while it is decoded: nodes, property entries and
/// retained text bytes. Charged as the wire is walked, so a hostile reply stops at the bound.
struct LayoutBudget {
    nodes: usize,
    props: usize,
    text_bytes: usize,
}

impl LayoutBudget {
    const fn new() -> Self {
        Self {
            nodes: MAX_LAYOUT_NODES,
            props: MAX_LAYOUT_PROPS,
            text_bytes: MAX_LAYOUT_TEXT_BYTES,
        }
    }
}

/// Decodes a `GetLayout` reply `(u revision, (ia{sv}av) root)` straight from the wire. The depth,
/// node, property and text limits apply while walking, so a hostile wide tree stops at the budget
/// instead of being fully materialised as `MessageItem`s first. Returns `None` for any other shape.
fn layout_from_wire(message: &Message) -> Option<MenuNode> {
    let mut args = message.iter_init();
    if !matches!(args.arg_type(), ArgType::UInt32) {
        return None;
    }
    args.next();
    if !matches!(args.arg_type(), ArgType::Struct | ArgType::Variant) {
        return None;
    }
    let mut budget = LayoutBudget::new();
    let node = menu_node_from_wire(&mut args, 0, &mut budget)?;
    // The reply is exactly the revision and one root.
    args.next();
    matches!(args.arg_type(), ArgType::Invalid).then_some(node)
}

/// Wire form of [`menu_node`]: `it` is positioned at one node (a struct, or a variant holding it).
fn menu_node_from_wire(
    it: &mut Iter<'_>,
    depth: usize,
    budget: &mut LayoutBudget,
) -> Option<MenuNode> {
    if depth > MAX_LAYOUT_WIRE_DEPTH || budget.nodes == 0 {
        return None;
    }
    budget.nodes -= 1;
    let mut fields = if matches!(it.arg_type(), ArgType::Variant) {
        it.recurse(ArgType::Variant)?.recurse(ArgType::Struct)?
    } else {
        it.recurse(ArgType::Struct)?
    };
    let id = fields.read::<i32>().ok()?;
    let props = menu_props_from_wire(&mut fields, budget)?;
    fields.next();
    let mut children = Vec::new();
    let mut array = match fields.arg_type() {
        ArgType::Array => fields.recurse(ArgType::Array),
        ArgType::Variant => fields.recurse(ArgType::Variant)?.recurse(ArgType::Array),
        _ => None,
    };
    if let Some(array) = array.as_mut() {
        while !matches!(array.arg_type(), ArgType::Invalid) {
            children.push(menu_node_from_wire(array, depth + 1, budget)?);
            array.next();
        }
    }
    Some(MenuNode {
        id,
        props,
        children,
    })
}

/// Entry-level reference for [`layout_from_wire`]: the same decode over already decoded items
/// (tests build replies this way).
#[cfg(test)]
fn layout_reply(items: &[MessageItem]) -> Option<MenuNode> {
    let [MessageItem::UInt32(_), root] = items else {
        return None;
    };
    let mut budget = MAX_LAYOUT_NODES;
    menu_node(root, 0, &mut budget)
}

/// Decodes one dbusmenu node. `budget` is the remaining node count for the whole reply, so a
/// hostile wide tree is refused as a whole instead of allocating without limit.
#[cfg(test)]
fn menu_node(item: &MessageItem, depth: usize, budget: &mut usize) -> Option<MenuNode> {
    if depth > MAX_LAYOUT_WIRE_DEPTH {
        return None;
    }
    if *budget == 0 {
        return None;
    }
    *budget -= 1;
    let MessageItem::Struct(fields) = unwrap_variant(item) else {
        return None;
    };
    let [MessageItem::Int32(id), props, children] = fields.as_slice() else {
        return None;
    };
    let children = match unwrap_variant(children) {
        MessageItem::Array(array) => array
            .iter()
            .map(|child| menu_node(child, depth + 1, budget))
            .collect::<Option<Vec<_>>>()?,
        _ => Vec::new(),
    };
    Some(MenuNode {
        id: *id,
        props: menu_props(props),
        children,
    })
}

/// Keeps the `a{sv}` properties the menu reducer reads; other value types are dropped. The live
/// path walks the wire instead ([`menu_props_from_wire`]); this is its reference.
#[cfg(test)]
fn menu_props(item: &MessageItem) -> BTreeMap<String, MenuValue> {
    let MessageItem::Dict(entries) = unwrap_variant(item) else {
        return BTreeMap::new();
    };
    entries
        .iter()
        .filter_map(|(key, value)| {
            let MessageItem::Str(name) = key else {
                return None;
            };
            let value = match unwrap_variant(value) {
                MessageItem::Str(text) => MenuValue::Str(text.clone()),
                MessageItem::Bool(flag) => MenuValue::Bool(*flag),
                MessageItem::Int32(number) => MenuValue::Int(*number),
                _ => return None,
            };
            Some((name.clone(), value))
        })
        .collect()
}

fn single_string(message: &Message) -> Option<String> {
    match message.get_items().as_slice() {
        [MessageItem::Str(value)] => Some(value.clone()),
        _ => None,
    }
}

/// Entry-level reference for [`props_from_reply`]: the same covered-entries projection over an
/// already decoded dict. Tests build replies as entries; production walks the wire lazily.
#[cfg(test)]
fn props_from_entries(
    entries: &[(MessageItem, MessageItem)],
    refresh: Refresh,
) -> BTreeMap<String, PropValue> {
    entries
        .iter()
        .filter_map(|(key, value)| match key {
            MessageItem::Str(name) if refresh.covers(name) => {
                Some((name.clone(), prop_value(name, value)))
            }
            _ => None,
        })
        .collect()
}

/// Decodes the single `a{sv}` argument of a `GetAll` reply, touching only the entries `refresh`
/// covers. Uncovered entries are stepped over with the libdbus iterator, so their values (for a
/// title-only refresh, the whole `IconPixmap` array) are never turned into `MessageItem`s. Returns
/// `None` unless the reply is exactly one `a{sv}`.
fn props_from_reply(message: &Message, refresh: Refresh) -> Option<BTreeMap<String, PropValue>> {
    let mut args = message.iter_init();
    let mut dict = args.recurse(ArgType::Array)?;
    // Any other single array (e.g. `as`) would otherwise decode to an empty map and blank the
    // cached title and icon; the old `MessageItem::Dict` match ignored such replies.
    if args.signature() != "a{sv}" {
        return None;
    }
    let mut props = BTreeMap::new();
    while matches!(dict.arg_type(), ArgType::DictEntry) {
        let mut entry = dict.recurse(ArgType::DictEntry)?;
        let name = entry.get::<&str>();
        entry.next();
        if let Some(name) = name.filter(|name| refresh.covers(name)) {
            if matches!(name, "IconPixmap" | "AttentionIconPixmap") {
                // Walked on the wire: the pixel bytes are validated then borrowed, never
                // materialised as one `MessageItem` per byte.
                // A wrong-shaped value clears the icon, as the decoded path did.
                let pixmaps = pixmaps_from_wire(&mut entry).unwrap_or_default();
                props.insert(name.to_owned(), PropValue::Pixmaps(pixmaps));
            } else if name == "ToolTip" {
                // Walked on the wire for the same reason: its icon array is never decoded. A
                // malformed tooltip is an empty title, as `prop_value` reduces it.
                let title = tooltip_title_from_wire(&mut entry).unwrap_or_default();
                props.insert(name.to_owned(), PropValue::Tooltip(title));
            } else if let Some(text) = text_from_wire(&mut entry) {
                // Same result as `prop_value` for a string, without copying the whole value first.
                props.insert(name.to_owned(), PropValue::Str(text));
            } else if let Some(value) = entry.get::<MessageItem>() {
                props.insert(name.to_owned(), prop_value(name, &value));
            }
        }
        dict.next();
    }
    if args.next() {
        return None;
    }
    Some(props)
}

/// The property names `ItemProps` projects; every other property is dropped while decoding, so
/// a reply never materialises strings, tooltip bodies or pixmap buffers nothing reads.
fn projected(name: &str) -> bool {
    matches!(
        name,
        "Id" | "Title"
            | "Status"
            | "IconName"
            | "AttentionIconName"
            | "IconThemePath"
            | "Menu"
            | "ItemIsMenu"
            | "ToolTip"
            | "IconPixmap"
            | "AttentionIconPixmap"
    )
}

fn prop_value(name: &str, item: &MessageItem) -> PropValue {
    let item = unwrap_variant(item);
    match (name, item) {
        ("ToolTip", MessageItem::Struct(fields)) => PropValue::Tooltip(match fields.get(2) {
            Some(MessageItem::Str(title)) => {
                truncate_on_boundary(title, MAX_ITEM_TEXT_BYTES).to_owned()
            }
            _ => String::new(),
        }),
        ("IconPixmap" | "AttentionIconPixmap", MessageItem::Array(array)) => {
            PropValue::Pixmaps(pixmaps(array))
        }
        ("Title", MessageItem::Str(value)) => {
            PropValue::Str(truncate_on_boundary(value, MAX_ITEM_TEXT_BYTES).to_owned())
        }
        (_, MessageItem::Str(value)) => {
            PropValue::Str(truncate_on_boundary(value, MAX_ITEM_TEXT_BYTES).to_owned())
        }
        (_, MessageItem::ObjectPath(path)) => PropValue::Str(path.to_string()),
        (_, MessageItem::Bool(value)) => PropValue::Bool(*value),
        _ => PropValue::Other,
    }
}

fn unwrap_variant(item: &MessageItem) -> &MessageItem {
    match item {
        MessageItem::Variant(inner) => unwrap_variant(inner),
        other => other,
    }
}

/// Decodes `a(iiay)`, dropping malformed entries (non-positive size, byte count mismatch, or
/// over the per-entry bound) and capping the entry count. Entries are read through the decoded
/// array (the reference for [`pixmaps_from_wire`], which the live reply path uses so a hostile reply cannot make the
/// decoder allocate more than [`MAX_PIXMAP_BYTES`] per entry).
fn pixmaps(entries: &[MessageItem]) -> Vec<IconPixmap> {
    entries
        .iter()
        .filter_map(|entry| {
            let MessageItem::Struct(fields) = entry else {
                return None;
            };
            let [
                MessageItem::Int32(width),
                MessageItem::Int32(height),
                MessageItem::Array(bytes),
            ] = fields.as_slice()
            else {
                return None;
            };
            let (width, height) = (u32::try_from(*width).ok()?, u32::try_from(*height).ok()?);
            let expected = (width as usize)
                .checked_mul(height as usize)?
                .checked_mul(4)?;
            if width == 0 || height == 0 || expected > MAX_PIXMAP_BYTES || expected != bytes.len() {
                return None;
            }
            let mut argb = Vec::with_capacity(expected);
            for byte in bytes.iter() {
                let MessageItem::Byte(value) = byte else {
                    return None;
                };
                argb.push(*value);
            }
            Some(IconPixmap {
                width,
                height,
                argb,
            })
        })
        .take(MAX_PIXMAPS)
        .collect()
}

/// Walks `v a(iiay)` on the wire: the size is validated before anything is copied, and each byte
/// array is borrowed from the message, so a hostile reply cannot make the decoder allocate more
/// than [`MAX_PIXMAP_BYTES`] per entry. Same filtering as [`pixmaps`]; `None` for any other shape.
fn pixmaps_from_wire(entry: &mut Iter<'_>) -> Option<Vec<IconPixmap>> {
    let mut variant = entry.recurse(ArgType::Variant)?;
    if variant.signature() != "a(iiay)" {
        return None;
    }
    let mut array = variant.recurse(ArgType::Array)?;
    let mut out = Vec::new();
    let mut scanned = 0;
    while matches!(array.arg_type(), ArgType::Struct) && scanned < MAX_PIXMAP_SCAN {
        scanned += 1;
        let mut fields = array.recurse(ArgType::Struct)?;
        let width = fields.read::<i32>().ok()?;
        let height = fields.read::<i32>().ok()?;
        let bytes = fields.get::<&[u8]>()?;
        if let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height))
            && let Some(expected) = (width as usize)
                .checked_mul(height as usize)
                .and_then(|pixels| pixels.checked_mul(4))
            && width != 0
            && height != 0
            && expected <= MAX_PIXMAP_BYTES
            && expected == bytes.len()
        {
            out.push(IconPixmap {
                width,
                height,
                argb: bytes.to_vec(),
            });
            if out.len() == MAX_PIXMAPS {
                break;
            }
        }
        array.next();
    }
    Some(out)
}

impl ThemeIconCache {
    /// The file an item's `IconName` names inside its `IconThemePath` directory, as the item's
    /// private icon directory is meant to be read: `<name>.svg` or `<name>.png` at the top, then the
    /// first such file in a bounded walk of the subdirectories. `None` leaves the name to the theme.
    ///
    /// A finished walk is reused while every directory it listed keeps its mtime. Adding, removing
    /// or renaming an entry changes its directory's mtime, so a changed icon is found on the next
    /// lookup. The size limit is checked on every call, whatever the cache says.
    fn resolve(&mut self, root: &str, name: &str) -> Option<String> {
        // A name with a separator (an absolute `IconName`, say) cannot be a file inside the theme
        // directory; walking the whole budget for it would only miss.
        if name.is_empty() || name.contains('/') {
            return None;
        }
        let dir = theme_root_dir(root)?;
        let key = (root.to_owned(), name.to_owned());
        let now = Instant::now();
        if let Some(lookup) = self.lookups.get(&key)
            && lookup.dir == dir
            && lookup
                .listed
                .iter()
                .all(|(listed, modified)| dir_mtime(listed) == Some(*modified))
        {
            return lookup.found.as_deref().and_then(sized_icon_path);
        }
        if let Some(lookup) = self.uncached.get(&key)
            && lookup.dir == dir
            && now.duration_since(lookup.at) < THEME_UNCACHED_TTL
        {
            return lookup.found.as_deref().and_then(sized_icon_path);
        }
        let mut walk = WalkLog::default();
        let mut budget = MAX_THEME_SCAN_ENTRIES;
        let found = find_named_icon(&dir, name, MAX_THEME_SCAN_DEPTH, &mut budget, &mut walk);
        let answer = found.as_deref().and_then(sized_icon_path);
        let wall_now = SystemTime::now();
        let settled = walk.listed.iter().all(|(_, modified)| {
            wall_now
                .duration_since(*modified)
                .is_ok_and(|age| age >= self.settle)
        });
        if !walk.unreplayable && settled && walk.listed.len() <= MAX_THEME_CACHE_DIRS {
            if self.lookups.len() >= MAX_THEME_CACHE_ENTRIES {
                self.lookups.clear();
            }
            self.lookups.insert(
                key,
                ThemeLookup {
                    dir,
                    listed: walk.listed,
                    found,
                },
            );
        } else {
            if self.uncached.len() >= MAX_THEME_CACHE_ENTRIES {
                self.uncached.clear();
            }
            self.uncached.insert(
                key,
                UncachedLookup {
                    dir,
                    at: now,
                    found,
                },
            );
        }
        answer
    }
}

/// What one `find_named_icon` walk listed, so `ThemeIconCache` can tell whether its answer still
/// holds.
#[derive(Default)]
struct WalkLog {
    /// Each directory listed, with the mtime read before its entries were.
    listed: Vec<(PathBuf, SystemTime)>,
    /// Set when an entry or directory could not be read. Such a walk cannot be replayed from mtimes.
    unreplayable: bool,
}

/// The modification time of the directory itself, not of its entries.
fn dir_mtime(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).and_then(|meta| meta.modified()).ok()
}

/// `path` as text when it is an icon file within `MAX_THEME_ICON_BYTES`.
fn sized_icon_path(path: &Path) -> Option<String> {
    if std::fs::metadata(path).ok()?.len() > MAX_THEME_ICON_BYTES {
        return None;
    }
    path.to_str().map(str::to_owned)
}

/// The canonical directory an item's `IconThemePath` names, when the tray may walk it. The root is
/// canonicalised before the allow check, so a symlink cannot carry it out of an allowed place.
fn theme_root_dir(root: &str) -> Option<PathBuf> {
    if !usable_theme_root(root) {
        return None;
    }
    let dir = std::fs::canonicalize(root).ok()?;
    theme_root_allowed(&dir).then_some(dir)
}

/// Whether a canonical directory may be an item's icon directory: a private temp or runtime
/// directory below its base (Electron, Flatpak and `AppImage` keep their icons there), or an
/// `icons`/`pixmaps` directory below a standard data root. Anything else is refused, so an item
/// cannot make the tray walk arbitrary parts of the disk.
fn theme_root_allowed(dir: &Path) -> bool {
    let private_bases = [
        std::env::temp_dir(),
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
    ]
    .into_iter()
    .chain(std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from));
    if private_bases
        .into_iter()
        .any(|base| strictly_within(dir, base))
    {
        return true;
    }
    let icon_dir = dir.components().any(|part| {
        matches!(
            part,
            Component::Normal(name) if name == "icons" || name == "pixmaps" || name == ".icons"
        )
    });
    if !icon_dir {
        return false;
    }
    let mut data_bases = vec![
        PathBuf::from("/usr/share"),
        PathBuf::from("/usr/local/share"),
        PathBuf::from("/var/lib/flatpak"),
    ];
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        data_bases.push(home.join(".local/share"));
        data_bases.push(home.join(".icons"));
    }
    data_bases
        .into_iter()
        .any(|base| strictly_within(dir, base))
}

/// True when `dir` is a proper descendant of `base`. A base that exists is compared canonically, so
/// a symlinked base such as a redirected `/tmp` still matches its real location.
fn strictly_within(dir: &Path, base: PathBuf) -> bool {
    // An empty base (an empty TMPDIR or XDG_RUNTIME_DIR) has no components, so `starts_with` would
    // accept every absolute directory. A relative base can never prefix an absolute one, so only an
    // absolute base is compared.
    if !base.is_absolute() {
        return false;
    }
    let base = std::fs::canonicalize(&base).unwrap_or(base);
    dir != base.as_path() && dir.starts_with(&base)
}

/// An absolute, plain directory path: no `..`, no `.`, no NUL, and bounded in length. An item
/// controls this value, so anything else would let it point the loader outside its own directory.
fn usable_theme_root(root: &str) -> bool {
    let path = Path::new(root);
    root.len() <= MAX_THEME_PATH_BYTES
        && !root.contains('\0')
        && path.is_absolute()
        && path
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
}

/// Searches `dir` for `name.svg` or `name.png`. A directory's own matching files win over its
/// subdirectories, which are then searched depth-first. `budget` caps the entries examined across
/// the whole walk. Symlinks are skipped whatever they point at, so an item cannot reach a file or
/// directory outside its own icon directory through one. Every directory listed is logged in `walk`.
fn find_named_icon(
    dir: &Path,
    name: &str,
    depth: usize,
    budget: &mut usize,
    walk: &mut WalkLog,
) -> Option<PathBuf> {
    // The mtime is read before the listing. A change made during the listing then leaves the
    // recorded mtime older than the directory, so the next lookup walks again.
    let (Some(modified), Ok(listing)) = (dir_mtime(dir), std::fs::read_dir(dir)) else {
        walk.unreplayable = true;
        return None;
    };
    walk.listed.push((dir.to_path_buf(), modified));
    let mut subdirs = Vec::new();
    for entry in listing {
        if *budget == 0 {
            // Entries past the budget are unlisted, so a change among them is invisible to the mtimes.
            walk.unreplayable = true;
            return None;
        }
        *budget -= 1;
        let Ok(entry) = entry else {
            walk.unreplayable = true;
            continue;
        };
        // `file_type` does not follow links; an unreadable entry is skipped rather than assumed.
        let Ok(kind) = entry.file_type() else {
            walk.unreplayable = true;
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            if depth > 0 {
                subdirs.push(path);
            }
        } else if kind.is_file()
            && path
                .file_name()
                .is_some_and(|file| file_is_named_icon(file, name))
        {
            return Some(path);
        }
    }
    subdirs
        .into_iter()
        .find_map(|subdir| find_named_icon(&subdir, name, depth - 1, budget, walk))
}

/// True when `file_name` is `<name>.svg` or `<name>.png`, or is `<name>` itself when the name
/// already ends in one of those extensions: `IconName=app.png` names the file `app.png`.
fn file_is_named_icon(file_name: &OsStr, name: &str) -> bool {
    let Some(file_name) = file_name.to_str() else {
        return false;
    };
    let Some(stem) = file_name
        .strip_suffix(".svg")
        .or_else(|| file_name.strip_suffix(".png"))
    else {
        return false;
    };
    stem == name || file_name == name
}

fn watcher_property(registry: &Registry, name: &str) -> Option<MessageItem> {
    match name {
        "RegisteredStatusNotifierItems" => {
            let items: Vec<MessageItem> = registry
                .registered_strings()
                .into_iter()
                .map(MessageItem::Str)
                .collect();
            let array = MessageItemArray::new(items, Signature::new("as").ok()?).ok()?;
            Some(MessageItem::Array(array))
        }
        "IsStatusNotifierHostRegistered" => Some(MessageItem::Bool(registry.host_registered())),
        "ProtocolVersion" => Some(MessageItem::Int32(PROTOCOL_VERSION)),
        _ => None,
    }
}

fn get_property(registry: &Registry, message: &Message) -> MessageDisposition {
    let items = message.get_items();
    let [MessageItem::Str(interface), MessageItem::Str(name)] = items.as_slice() else {
        return MessageDisposition::Unhandled;
    };
    if interface != WATCHER_INTERFACE {
        return MessageDisposition::Unhandled;
    }
    let Some(value) = watcher_property(registry, name) else {
        return MessageDisposition::Unhandled;
    };
    let mut reply = message.method_return();
    reply.append_items(&[MessageItem::Variant(Box::new(value))]);
    MessageDisposition::Reply(reply)
}

fn get_all(registry: &Registry, message: &Message) -> MessageDisposition {
    let items = message.get_items();
    let [MessageItem::Str(interface)] = items.as_slice() else {
        return MessageDisposition::Unhandled;
    };
    if interface != WATCHER_INTERFACE {
        return MessageDisposition::Unhandled;
    }
    let entries: Vec<(MessageItem, MessageItem)> = [
        "RegisteredStatusNotifierItems",
        "IsStatusNotifierHostRegistered",
        "ProtocolVersion",
    ]
    .into_iter()
    .filter_map(|name| {
        let value = watcher_property(registry, name)?;
        Some((
            MessageItem::Str(name.to_owned()),
            MessageItem::Variant(Box::new(value)),
        ))
    })
    .collect();
    let Ok(dict) = MessageItem::new_dict(entries) else {
        return MessageDisposition::Unhandled;
    };
    let mut reply = message.method_return();
    reply.append_items(&[dict]);
    MessageDisposition::Reply(reply)
}

/// True only for the bus daemon's own `NameOwnerChanged`.
///
/// A match rule filters broadcasts, not unicasts: any peer can address a signal carrying the
/// daemon's interface and member to this connection, and the bus stamps the peer's unique name in
/// `sender`. Removing items for such a signal would let any client empty the tray, so the sender is
/// the only proof that a name really left the bus.
fn is_daemon_name_owner_change(message: &Message) -> bool {
    message.msg_type() == MessageType::Signal
        && flamewm_dbus_reactor::sent_by_bus_daemon(message)
        && message.interface().as_deref() == Some(DBUS_INTERFACE)
        && message.member().as_deref() == Some(NAME_OWNER_CHANGED)
}

fn emit(pump: &BusPump, member: &str, argument: Option<&str>) {
    let Ok(signal) = Message::new_signal(WATCHER_PATH, WATCHER_INTERFACE, member) else {
        return;
    };
    let signal = match argument {
        Some(value) => signal.append1(value.to_owned()),
        None => signal,
    };
    let _ = pump.send(signal);
}

/// The failure a match rule's acknowledgment reports, or `None` while it is pending or accepted.
fn match_failure(outcome: MatchCallOutcome) -> Option<String> {
    match outcome {
        MatchCallOutcome::Ready | MatchCallOutcome::Pending => None,
        MatchCallOutcome::Failed(error) => Some(error),
        MatchCallOutcome::Expired => Some("no reply from the bus daemon".to_owned()),
    }
}

/// Fails once any signal rule was refused or went unanswered past the reactor's bound.
fn match_acks(matches: &[MatchSubscription], now: Instant) -> FlameResult<()> {
    for subscription in matches {
        if let Some(error) = match_failure(subscription.poll(now)) {
            return Err(flamewm_api::FlameError::unavailable(format!(
                "cannot watch StatusNotifier signals ({}): {error}",
                subscription.rule()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod prop_refresh_tests {
    use super::*;

    #[test]
    fn each_signal_member_maps_to_its_minimal_prop_set() {
        for member in ["NewIcon", "NewAttentionIcon", "NewOverlayIcon"] {
            let icon = Refresh::for_member(member);
            assert!(
                icon.covers("IconPixmap") && icon.covers("IconName"),
                "{member}"
            );
            assert!(!icon.covers("ToolTip") && !icon.covers("Title"), "{member}");
            assert!(!icon.covers("Status") && !icon.is_everything(), "{member}");
        }
        let tooltip = Refresh::for_member("NewToolTip");
        assert!(tooltip.covers("ToolTip"));
        assert!(!tooltip.covers("IconPixmap") && !tooltip.covers("Title"));
        let title = Refresh::for_member("NewTitle");
        assert!(title.covers("Title"));
        assert!(!title.covers("ToolTip") && !title.covers("IconPixmap"));
        for member in ["NewMenu", "NewIconThemePath", "Unknown"] {
            let every = Refresh::for_member(member);
            assert!(every.is_everything(), "{member}");
            assert!(
                every.covers("Status") && every.covers("IconPixmap"),
                "{member}"
            );
        }
        let status = Refresh::for_member("NewStatus");
        assert!(!status.is_everything(), "NewStatus");
        assert!(status.covers("Status"), "NewStatus");
        assert!(
            !status.covers("IconPixmap") && !status.covers("IconName") && !status.covers("Title"),
            "NewStatus"
        );
    }

    #[test]
    fn status_refresh_merges_only_status() {
        let cached = ItemProps {
            title: "Keep".into(),
            status: crate::item::Status::Active,
            ..ItemProps::default()
        };
        let fresh = ItemProps {
            title: "Ignored".into(),
            status: crate::item::Status::NeedsAttention,
            ..ItemProps::default()
        };
        let merged = Refresh::for_member("NewStatus").merge(&cached, fresh);
        assert_eq!(merged.status, crate::item::Status::NeedsAttention);
        assert_eq!(merged.title, "Keep");
    }

    #[test]
    fn attention_icon_signal_refreshes_only_attention_fields() {
        let refresh = Refresh::for_member("NewAttentionIcon");
        assert!(refresh.covers("AttentionIconName") && refresh.covers("AttentionIconPixmap"));
        assert!(!refresh.covers("Status") && !refresh.covers("Title"));
        assert!(projected("AttentionIconName") && projected("AttentionIconPixmap"));
        let cached = ItemProps {
            status: crate::item::Status::NeedsAttention,
            icon_name: "idle".into(),
            ..ItemProps::default()
        };
        let fresh = ItemProps {
            attention_icon_name: "message-new".into(),
            status: crate::item::Status::Active,
            ..ItemProps::default()
        };
        let merged = refresh.merge(&cached, fresh);
        assert_eq!(merged.attention_icon_name, "message-new");
        assert_eq!(merged.status, crate::item::Status::NeedsAttention);
    }

    #[test]
    fn partial_signal_on_item_without_full_snapshot_refreshes_everything() {
        let key = parse_registration("org.example.Tray-42-1", Some(":1.9")).unwrap();
        let mut state = WatcherState::default();
        state.mark_dirty(key.clone(), Refresh::for_member("NewStatus"));
        assert_eq!(
            state.dirty.get(&key),
            Some(&Refresh::for_member("NewStatus"))
        );
        state.dirty.clear();
        state.needs_full.insert(key.clone());
        state.mark_dirty(key.clone(), Refresh::for_member("NewStatus"));
        assert_eq!(state.dirty.get(&key), Some(&Refresh::EVERYTHING));
    }

    #[test]
    fn combined_refreshes_union_and_everything_absorbs() {
        let mixed = Refresh::for_member("NewTitle").union(Refresh::for_member("NewIcon"));
        assert!(mixed.covers("Title") && mixed.covers("IconPixmap"));
        assert!(!mixed.covers("ToolTip") && !mixed.is_everything());
        assert!(mixed.union(Refresh::EVERYTHING).covers("Status"));
    }

    #[test]
    fn title_refresh_never_decodes_icon_pixmap() {
        let props = props_from_entries(
            &[
                (
                    MessageItem::Str("Title".into()),
                    MessageItem::Variant(Box::new(MessageItem::Str("New".into()))),
                ),
                (
                    MessageItem::Str("IconPixmap".into()),
                    MessageItem::Variant(Box::new(MessageItem::Str("unused".into()))),
                ),
            ],
            Refresh::TITLE,
        );
        assert!(props.contains_key("Title"));
        assert!(!props.contains_key("IconPixmap"));
    }

    #[test]
    fn subset_merge_keeps_unrelated_cached_fields() {
        let cached = ItemProps {
            id: "app".into(),
            title: "Old title".into(),
            tooltip_title: "Old tip".into(),
            icon_name: "old-icon".into(),
            icon_pixmaps: vec![IconCacheKey {
                width: 1,
                height: 1,
                fingerprint: 7,
            }],
            ..ItemProps::default()
        };
        let fresh = ItemProps {
            title: "New title".into(),
            ..ItemProps::default()
        };
        let merged = Refresh::TITLE.merge(&cached, fresh);
        assert_eq!(merged.title, "New title");
        assert_eq!(merged.id, "app");
        assert_eq!(merged.tooltip_title, "Old tip");
        assert_eq!(merged.icon_name, "old-icon");
        assert_eq!(merged.icon_pixmaps, cached.icon_pixmaps);
    }
}

#[cfg(test)]
mod layout_slot_tests {
    use super::*;

    fn item(service: &str) -> ItemKey {
        ItemKey::new(service, "/StatusNotifierItem").expect("item key")
    }

    #[test]
    fn a_new_layout_request_evicts_the_superseded_items_reply_and_request() {
        let mut state = WatcherState::default();
        let first = item(":1.1");
        let second = item(":1.2");

        state.begin_layout(&first, "/MenuBar", 10);
        // The first item answers, and nobody takes the reply before the next right-click.
        state.pending.remove(&10);
        state.layouts.insert(first.clone(), LayoutReply::Failed);

        state.begin_layout(&second, "/MenuBar", 11);
        assert_eq!(state.layouts.len(), 0);
        assert_eq!(state.pending.len(), 1);
        assert_eq!(
            state.pending.get(&11),
            Some(&Pending::AboutToShow(second.clone(), "/MenuBar".to_owned()))
        );
    }

    #[test]
    fn cancel_drops_the_pending_request_and_any_reply_for_that_item_only() {
        let mut state = WatcherState::default();
        let silent = item(":1.3");
        let other = item(":1.4");

        state.begin_layout(&silent, "/MenuBar", 20);
        state.cancel_layout(&silent);
        assert_eq!(state.pending.len(), 0);
        assert_eq!(state.layouts.len(), 0);

        state.begin_layout(&other, "/MenuBar", 21);
        state.cancel_layout(&silent);
        assert_eq!(
            state.pending.get(&21),
            Some(&Pending::AboutToShow(other, "/MenuBar".to_owned()))
        );
    }

    #[test]
    fn a_layout_is_read_only_after_its_about_to_show_answer() {
        let mut state = WatcherState::default();
        let item = item(":1.5");
        state.begin_layout(&item, "/MenuBar", 30);
        // Until AboutToShow is answered, no GetLayout is outstanding for this item.
        assert!(
            !state
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::Layout(_)))
        );
    }
}

#[cfg(test)]
mod request_timeout_tests {
    use super::*;

    fn item(service: &str) -> ItemKey {
        ItemKey::new(service, "/StatusNotifierItem").expect("item key")
    }

    #[test]
    fn only_requests_unanswered_past_the_timeout_are_taken_and_only_once() {
        let mut state = WatcherState::default();
        let silent = item(":1.6");
        let answered = item(":1.7");
        state.track(40, Pending::Layout(silent.clone()));
        state.track(41, Pending::Props(answered, Refresh::EVERYTHING));
        // The second request was answered: its serial leaves `pending` and only a stale timestamp.
        state.pending.remove(&41);

        let later = Instant::now() + REQUEST_TIMEOUT;
        assert_eq!(
            state.take_expired(later),
            vec![Pending::Layout(silent.clone())]
        );
        assert!(state.sent_at.is_empty());
        assert!(state.take_expired(later).is_empty());
    }

    #[test]
    fn a_fresh_request_is_not_taken() {
        let mut state = WatcherState::default();
        state.track(50, Pending::Layout(item(":1.8")));
        assert!(state.take_expired(Instant::now()).is_empty());
        assert_eq!(state.pending.len(), 1);
    }

    #[test]
    fn next_expiry_is_the_earliest_in_flight_timeout() {
        let mut state = WatcherState::default();
        assert_eq!(state.next_expiry(), None);
        state.track(60, Pending::Layout(item(":1.9")));
        let sent = state.sent_at[&60];
        assert_eq!(state.next_expiry(), Some(sent + REQUEST_TIMEOUT));
        // A settled request no longer holds the wake, even though its timestamp remains.
        state.pending.remove(&60);
        assert_eq!(state.next_expiry(), None);
    }

    #[test]
    fn match_acks_fail_only_when_the_bus_refused_or_never_answered() {
        assert_eq!(match_failure(MatchCallOutcome::Ready), None);
        assert_eq!(match_failure(MatchCallOutcome::Pending), None);
        assert_eq!(
            match_failure(MatchCallOutcome::Failed("denied".to_owned())),
            Some("denied".to_owned())
        );
        assert!(match_failure(MatchCallOutcome::Expired).is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Array with an explicit full signature, so empty arrays are representable.
    fn array(signature: &str, items: Vec<MessageItem>) -> MessageItem {
        MessageItem::Array(
            MessageItemArray::new(items, Signature::new(signature).expect("signature"))
                .expect("array"),
        )
    }

    fn pixmap_item(width: i32, height: i32, bytes: Vec<u8>) -> MessageItem {
        MessageItem::Struct(vec![
            MessageItem::Int32(width),
            MessageItem::Int32(height),
            array("ay", bytes.into_iter().map(MessageItem::Byte).collect()),
        ])
    }

    #[test]
    fn icon_pixmap_decodes_valid_entries_and_drops_malformed_ones() {
        let valid = pixmap_item(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        let short = pixmap_item(2, 2, vec![0; 8]);
        let zero = pixmap_item(0, 0, Vec::new());
        let decoded = pixmaps(&[valid, short, zero, MessageItem::Int32(7)]);
        assert_eq!(
            decoded,
            vec![IconPixmap {
                width: 2,
                height: 1,
                argb: vec![1, 2, 3, 4, 5, 6, 7, 8],
            }]
        );
    }

    #[test]
    fn tooltip_keeps_title_and_pixmap_property_reaches_item_props() {
        let tooltip = MessageItem::Variant(Box::new(MessageItem::Struct(vec![
            MessageItem::Str("icon".into()),
            array("a(iiay)", Vec::new()),
            MessageItem::Str("Network connected".into()),
            MessageItem::Str("body".into()),
        ])));
        let pixmaps_value = MessageItem::Variant(Box::new(array(
            "a(iiay)",
            vec![pixmap_item(1, 1, vec![9, 9, 9, 9])],
        )));
        let props = props_from_entries(
            &[
                (MessageItem::Str("ToolTip".into()), tooltip),
                (MessageItem::Str("IconPixmap".into()), pixmaps_value),
                (
                    MessageItem::Str("IconName".into()),
                    MessageItem::Variant(Box::new(MessageItem::Str("network-wired".into()))),
                ),
            ],
            Refresh::EVERYTHING,
        );
        let item = ItemProps::from_props(&props);
        assert_eq!(item.tooltip_title, "Network connected");
        assert_eq!(item.icon_pixmaps.len(), 1);
        assert_eq!(item.icon_name, "network-wired");
    }

    #[test]
    fn item_snapshot_key_resolves_through_the_bounded_icon_cache() {
        let props = props_from_entries(
            &[(
                MessageItem::Str("IconPixmap".into()),
                MessageItem::Variant(Box::new(array(
                    "a(iiay)",
                    vec![pixmap_item(1, 1, vec![9, 9, 9, 9])],
                ))),
            )],
            Refresh::EVERYTHING,
        );
        let item = ItemProps::from_owned_props(props);
        let key = item.icon_pixmaps[0];
        let mut cache = IconCache::new();
        assert_eq!(
            cache.insert(
                IconPixmap {
                    width: 1,
                    height: 1,
                    argb: vec![9, 9, 9, 9],
                },
                &BTreeSet::new()
            ),
            Some(key)
        );
        assert_eq!(
            cache.peek(&key).map(|p| p.argb.clone()),
            Some(vec![9, 9, 9, 9])
        );
    }

    #[test]
    fn layout_reply_decodes_nested_menu_and_rejects_malformed_root() {
        let props = |pairs: Vec<(&str, MessageItem)>| {
            if pairs.is_empty() {
                return array("a{sv}", vec![]);
            }
            MessageItem::new_dict(
                pairs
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
        };
        let child = MessageItem::Variant(Box::new(MessageItem::Struct(vec![
            MessageItem::Int32(7),
            props(vec![("label", MessageItem::Str("_Quit".to_owned()))]),
            array("av", vec![]),
        ])));
        let root = MessageItem::Struct(vec![
            MessageItem::Int32(0),
            props(vec![]),
            array("av", vec![child]),
        ]);
        let node = layout_reply(&[MessageItem::UInt32(3), root]).expect("layout decodes");
        assert_eq!(node.children.len(), 1);
        assert_eq!(node.children[0].id, 7);
        assert_eq!(
            node.children[0].props.get("label"),
            Some(&MenuValue::Str("_Quit".to_owned()))
        );
        assert_eq!(layout_reply(&[MessageItem::UInt32(3)]), None);
        assert_eq!(
            layout_reply(&[MessageItem::UInt32(3), MessageItem::Int32(1)]),
            None
        );
    }

    #[test]
    fn layout_reply_refuses_trees_beyond_the_total_node_budget() {
        let leaf = || {
            MessageItem::Variant(Box::new(MessageItem::Struct(vec![
                MessageItem::Int32(1),
                array("a{sv}", vec![]),
                array("av", vec![]),
            ])))
        };
        let wide_root = MessageItem::Struct(vec![
            MessageItem::Int32(0),
            array("a{sv}", vec![]),
            array("av", (0..MAX_LAYOUT_NODES).map(|_| leaf()).collect()),
        ]);
        // The root plus MAX_LAYOUT_NODES children is one node over the budget.
        assert_eq!(layout_reply(&[MessageItem::UInt32(1), wide_root]), None);

        let at_budget = MessageItem::Struct(vec![
            MessageItem::Int32(0),
            array("a{sv}", vec![]),
            array("av", (0..MAX_LAYOUT_NODES - 1).map(|_| leaf()).collect()),
        ]);
        let node = layout_reply(&[MessageItem::UInt32(1), at_budget]).expect("fits budget");
        assert_eq!(node.children.len(), MAX_LAYOUT_NODES - 1);
    }

    #[test]
    fn icon_theme_root_must_be_an_absolute_plain_directory() {
        assert!(usable_theme_root("/usr/share/app/icons"));
        for hostile in ["", "icons", "/usr/../etc", "/a/b/../c", "/a\0b"] {
            assert!(!usable_theme_root(hostile), "{hostile:?}");
        }
        // A root that exists nowhere yields no file, so the name stays a theme name.
        let mut cache = ThemeIconCache::default();
        assert_eq!(
            cache.resolve("/nonexistent/flamewm-theme-root", "app-status"),
            None
        );
        assert_eq!(cache.resolve("/usr/share", ""), None);
    }

    /// A directory under the system temp dir, unique to one test and removed on drop. No new
    /// dependency: the same `temp_dir` pattern the shell's icon tests use.
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("flamewm-tray-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch dir");
            Self(dir)
        }

        fn touch(&self, relative: &str) -> PathBuf {
            let path = self.0.join(relative);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("subdir");
            std::fs::write(&path, b"icon").expect("icon file");
            path
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn resolved(root: &Path, name: &str) -> Option<PathBuf> {
        ThemeIconCache::default()
            .resolve(root.to_str().expect("utf-8 root"), name)
            .map(PathBuf::from)
    }

    #[test]
    fn cached_lookup_follows_changes_in_the_theme_directory() {
        let scratch = ScratchDir::new("cache-refresh");
        let root = scratch.0.to_str().expect("utf-8 root").to_owned();
        let first = scratch.touch("app-status.png");
        // Zero settle time, so the walk is stored at once and the cache is what gets exercised.
        let mut cache = ThemeIconCache {
            settle: Duration::ZERO,
            ..ThemeIconCache::default()
        };
        let first_text = first.to_str().expect("utf-8 path").to_owned();
        assert_eq!(cache.resolve(&root, "app-status"), Some(first_text.clone()));
        // Same directory, unchanged: the stored answer is served.
        assert_eq!(cache.resolve(&root, "app-status"), Some(first_text));

        // Directory mtimes can be coarse, so the change waits past one tick before it is made.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::remove_file(&first).expect("remove icon");
        assert_eq!(cache.resolve(&root, "app-status"), None);

        std::thread::sleep(Duration::from_millis(20));
        let second = scratch.touch("app-status.svg");
        assert_eq!(
            cache.resolve(&root, "app-status"),
            Some(second.to_str().expect("utf-8 path").to_owned())
        );
    }

    #[test]
    fn walk_too_recent_to_cache_is_reused_for_a_short_ttl() {
        let scratch = ScratchDir::new("uncached-ttl");
        let root = scratch.0.to_str().expect("utf-8 root").to_owned();
        let first = scratch.touch("app-status.png");
        // The directory was written just now, so the walk sits inside the settle window and is not
        // stored. A repeat lookup within the TTL must reuse the answer instead of walking again.
        let mut cache = ThemeIconCache::default();
        let first_text = first.to_str().expect("utf-8 path").to_owned();
        assert_eq!(cache.resolve(&root, "app-status"), Some(first_text.clone()));
        assert!(cache.lookups.is_empty());
        let key = (root.clone(), "app-status".to_owned());
        let walked_at = cache.uncached[&key].at;
        // The repeat lookup reuses the stored walk: the entry keeps its timestamp.
        assert_eq!(cache.resolve(&root, "app-status"), Some(first_text.clone()));
        assert_eq!(cache.uncached[&key].at, walked_at, "no second walk");
        // The stored path is still checked against the disk, so a removed icon is never served.
        std::fs::remove_file(&first).expect("remove icon");
        assert_eq!(cache.resolve(&root, "app-status"), None);
        assert_eq!(cache.uncached[&key].at, walked_at, "no second walk");
    }

    #[test]
    fn lookup_cache_stays_within_its_entry_bound() {
        let scratch = ScratchDir::new("cache-bound");
        scratch.touch("present.png");
        let root = scratch.0.to_str().expect("utf-8 root").to_owned();
        let mut cache = ThemeIconCache {
            settle: Duration::ZERO,
            ..ThemeIconCache::default()
        };
        for index in 0..(MAX_THEME_CACHE_ENTRIES * 2) {
            cache.resolve(&root, &format!("missing-{index}"));
        }
        assert!(cache.lookups.len() <= MAX_THEME_CACHE_ENTRIES);
    }

    #[test]
    fn rejection_log_admits_one_line_per_interval_and_counts_the_rest() {
        let mut log = RejectLog::default();
        let start = Instant::now();
        assert_eq!(log.admit(start), Some(0));
        assert_eq!(log.admit(start + Duration::from_secs(1)), None);
        assert_eq!(log.admit(start + Duration::from_secs(2)), None);
        assert_eq!(log.admit(start + RejectLog::INTERVAL), Some(2));
        assert_eq!(
            log.admit(start + RejectLog::INTERVAL + Duration::from_millis(1)),
            None
        );
    }

    #[test]
    fn icon_name_resolves_to_a_file_in_a_real_theme_directory() {
        let scratch = ScratchDir::new("resolve");
        let top = scratch.touch("app-status.svg");
        let nested = scratch.touch("hicolor/48x48/apps/deep.png");
        let root = scratch.0.clone();
        assert_eq!(resolved(&root, "app-status"), Some(top));
        assert_eq!(resolved(&root, "deep"), Some(nested));
        assert_eq!(resolved(&root, "missing"), None);
        // Only `.svg` and `.png` count; another extension is never picked up.
        scratch.touch("other.xpm");
        assert_eq!(resolved(&root, "other"), None);
    }

    #[test]
    fn dotted_icon_name_matches_the_file_it_spells_out() {
        let scratch = ScratchDir::new("dotted");
        let named = scratch.touch("app.png");
        let reverse_domain = scratch.touch("org.example.Tray.svg");
        let root = scratch.0.clone();
        // `IconName=app.png` names `app.png`, not `app.png.png`.
        assert_eq!(resolved(&root, "app.png"), Some(named));
        // A reverse-domain name matches `<name>.svg` through the file stem, as before.
        assert_eq!(resolved(&root, "org.example.Tray"), Some(reverse_domain));
        // The extension in the name must match the file's extension.
        assert_eq!(resolved(&root, "app.svg"), None);
    }

    #[test]
    fn theme_scan_stops_at_the_depth_bound() {
        let scratch = ScratchDir::new("depth");
        // Four directory levels below the root are searched; a fifth is not.
        let within = scratch.touch("a/b/c/d/within.png");
        scratch.touch("a/b/c/d/e/beyond.png");
        let root = scratch.0.clone();
        assert_eq!(resolved(&root, "within"), Some(within));
        assert_eq!(resolved(&root, "beyond"), None);
    }

    #[test]
    fn theme_scan_skips_symlinks_and_oversized_files() {
        let scratch = ScratchDir::new("hostile");
        let outside = scratch.touch("outside/secret.png");
        let root = scratch.0.join("icons");
        std::fs::create_dir_all(&root).expect("icons dir");
        std::os::unix::fs::symlink(outside, root.join("linked.png")).expect("symlink");
        assert_eq!(resolved(&root, "linked"), None);

        let huge = root.join("huge.png");
        std::fs::File::create(huge)
            .and_then(|file| file.set_len(MAX_THEME_ICON_BYTES + 1))
            .expect("sparse file");
        assert_eq!(resolved(&root, "huge"), None);
    }

    #[test]
    fn icon_name_with_a_separator_is_never_a_theme_file() {
        let scratch = ScratchDir::new("separator");
        scratch.touch("app.png");
        let root = scratch.0.clone();
        assert_eq!(resolved(&root, "/usr/share/app.png"), None);
        assert_eq!(resolved(&root, "../app"), None);
    }

    /// Marshals a `GetAll` reply carrying `entries` and reads it back, so the parse under test
    /// is the wire decoder the watcher uses on a live reply.
    fn get_all_reply(entries: Vec<(MessageItem, MessageItem)>) -> Message {
        let mut call = Message::new_method_call(
            "org.example.Item",
            "/StatusNotifierItem",
            PROPERTIES_INTERFACE,
            "GetAll",
        )
        .expect("call");
        call.set_serial(1);
        let mut reply = call.method_return();
        reply.set_serial(2);
        reply.append_items(&[MessageItem::new_dict(entries).expect("dict")]);
        let mut bytes = Vec::new();
        reply
            .marshal(|chunk| -> Result<(), ()> {
                bytes.extend_from_slice(chunk);
                Ok(())
            })
            .expect("marshal");
        Message::demarshal(&bytes).expect("demarshal")
    }

    fn variant_str(value: &str) -> MessageItem {
        MessageItem::Variant(Box::new(MessageItem::Str(value.into())))
    }

    #[test]
    fn icon_theme_path_is_parsed_on_icon_refreshes_only() {
        let reply = get_all_reply(vec![
            (MessageItem::Str("IconName".into()), variant_str("app")),
            (
                MessageItem::Str("IconThemePath".into()),
                variant_str("/opt/app/icons"),
            ),
            (MessageItem::Str("Title".into()), variant_str("Not an icon")),
        ]);
        let icon = props_from_reply(&reply, Refresh::ICON).expect("a{sv} reply");
        assert_eq!(
            icon.get("IconThemePath"),
            Some(&PropValue::Str("/opt/app/icons".into()))
        );
        assert_eq!(icon.get("IconName"), Some(&PropValue::Str("app".into())));
        assert!(!icon.contains_key("Title"));

        let title = props_from_reply(&reply, Refresh::TITLE).expect("a{sv} reply");
        assert!(!title.contains_key("IconThemePath"));
        assert!(title.contains_key("Title"));
    }

    #[test]
    fn icon_theme_root_is_limited_to_private_and_icon_directories() {
        for allowed in [
            "/usr/share/icons/hicolor",
            "/usr/local/share/pixmaps/app",
            "/tmp/.org.chromium.Chromium.x1/icons",
            "/var/tmp/.mount_app/usr/share/icons",
        ] {
            assert!(theme_root_allowed(Path::new(allowed)), "{allowed}");
        }
        for refused in [
            "/etc",
            "/etc/icons",
            "/usr/share/doc/app",
            "/home/someone/Documents",
            "/home/someone/Documents/icons",
            "/tmp",
            "/tmp-other/icons",
        ] {
            assert!(!theme_root_allowed(Path::new(refused)), "{refused}");
        }
    }

    #[test]
    fn empty_or_relative_base_never_admits_a_directory() {
        let dir = Path::new("/usr/share/icons/hicolor");
        assert!(!strictly_within(dir, PathBuf::new()));
        assert!(!strictly_within(dir, PathBuf::from("share")));
        assert!(strictly_within(dir, PathBuf::from("/usr/share")));
    }
}

#[cfg(test)]
mod foreign_watcher_tests {
    use super::*;
    use crate::registry::MAX_ITEMS_PER_SENDER;

    fn item(service: &str, path: &str) -> ItemKey {
        ItemKey::new(service, path).expect("item key")
    }

    #[test]
    fn foreign_signals_map_to_adds_and_removals_of_the_same_item() {
        let key = item(":1.7", "/StatusNotifierItem");
        let argument = key.registry_string();
        assert_eq!(
            foreign_change("StatusNotifierItemRegistered", &argument),
            Some(ForeignChange::Added(key.clone()))
        );
        assert_eq!(
            foreign_change("StatusNotifierItemUnregistered", &argument),
            Some(ForeignChange::Removed(key))
        );
    }

    #[test]
    fn foreign_signals_ignore_other_members_and_empty_arguments() {
        let key = item(":1.7", "/StatusNotifierItem");
        assert_eq!(
            foreign_change("StatusNotifierHostRegistered", &key.registry_string()),
            None
        );
        assert_eq!(foreign_change("StatusNotifierItemRegistered", ""), None);
    }

    #[test]
    fn adopting_listed_items_skips_duplicates_and_malformed_entries() {
        let first = item(":1.1", "/StatusNotifierItem");
        let second = item(":1.2", "/StatusNotifierItem");
        let entries = vec![
            first.registry_string(),
            first.registry_string(),
            String::new(),
            second.registry_string(),
        ];
        let mut registry = Registry::default();
        let added = adopt_foreign_items(&mut registry, &entries);
        assert_eq!(added, vec![first.clone(), second.clone()]);
        // A second listing adds nothing new: the items are already known.
        assert!(adopt_foreign_items(&mut registry, &entries).is_empty());
    }

    #[test]
    fn adopting_listed_items_stops_at_the_per_sender_budget() {
        let entries: Vec<String> = (0..MAX_ITEMS_PER_SENDER + 1)
            .map(|index| item(":1.9", &format!("/Item{index}")).registry_string())
            .collect();
        let mut registry = Registry::default();
        let added = adopt_foreign_items(&mut registry, &entries);
        assert_eq!(added.len(), MAX_ITEMS_PER_SENDER);
    }

    #[test]
    fn adopted_items_are_removed_with_their_service_name() {
        let key = item(":1.3", "/StatusNotifierItem");
        let mut registry = Registry::default();
        assert!(adopt_foreign_item(&mut registry, &key));
        let gone = registry.remove_for_name(":1.3");
        assert_eq!(gone, vec![key]);
    }
}
