//! Async shell icon loader: one worker thread owns `IconResolver`.
//! Main thread never resolves synchronously; it `try_sends` requests and
//! drains completed rasters per tick. No X calls happen in the worker.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};

use flamewm_integrations_linux::icon_service::ThemeRebuilder;
use flamewm_integrations_linux::icons::{IconResolver, IconSize, Rgb8Raster};

/// Worker-side end of the icon wake pipe. A wake byte is written only while no earlier one is
/// unread (`armed` is set here and cleared by the reader), so a burst of replies costs one byte
/// and the worker never waits on the pipe. The stream is nonblocking: when the pipe is full it
/// still holds an unread wake byte, so the reader wakes either way.
struct WakeWriter {
    stream: UnixStream,
    armed: Arc<AtomicBool>,
}

impl WakeWriter {
    fn notify(&mut self) {
        if self.armed.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.stream.write(&[1]);
    }
}

/// Installs a rebuilt lookup index that the rebuild thread published, and notifies the resolver's
/// generation-keyed caches. Only a newer snapshot is taken, so a result built before a theme change
/// cannot undo that change. Returns true on swap. Never blocks: the build ran on the rebuild thread.
fn apply_ready_index(
    resolver: &mut IconResolver,
    rebuilder: &ThemeRebuilder,
    epoch: &AtomicU64,
    wake: &mut WakeWriter,
) -> bool {
    let Some(next) = rebuilder.take() else {
        return false;
    };
    if next.generation <= resolver.shared_index().generation {
        return false;
    }
    resolver.set_shared_index(next);
    // Adopted from the index, the canonical generation, so one number feeds both the resolver
    // caches and the worker→main snapshot.
    let generation = resolver.theme_generation();
    resolver.notify_theme_changed(generation);
    // Release pairs with the Acquire in `observe_index_change`. The wake tells the main thread.
    epoch.store(generation, Ordering::Release);
    wake.notify();
    true
}

/// Test helper: queues a watch check, then takes a finished result if one is ready. The worker
/// applies results through [`apply_ready_index`] instead.
#[cfg(test)]
fn refresh_icon_index(resolver: &mut IconResolver, rebuilder: &ThemeRebuilder) -> bool {
    rebuilder.request(resolver.shared_index().clone());
    let Some(next) = rebuilder.take() else {
        return false;
    };
    resolver.set_shared_index(next);
    let generation = resolver.theme_generation();
    resolver.notify_theme_changed(generation);
    true
}

/// Resolves one shell icon raster: the requested name, then the themed generic
/// application names, then the bundled theme-independent glyph. Brand rasters
/// are never returned, and a miss is never cached as final by the caller.
fn resolve_icon_raster(
    resolver: &mut IconResolver,
    name: &str,
    size: IconSize,
) -> Option<Rgb8Raster> {
    let accept = |raster: &Rgb8Raster| !is_brand_fallback(raster);
    candidate_names(name)
        .find_map(|candidate| resolver.prepare_name(candidate, size).ok().filter(accept))
        // Steam may omit a per-game icon when no desktop shortcut was created.
        .or_else(|| {
            name.strip_prefix("steam_icon_")
                .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|_| resolver.prepare_name("steam", size).ok().filter(accept))
        })
        // A missing launcher icon still shows a normal application icon from the
        // current theme (theme inheritance and pixmaps included), not a blank row.
        // The bundled glyph is only the last resort when the theme has none of them.
        .or_else(|| {
            GENERIC_APP_ICONS
                .iter()
                .find_map(|generic| resolver.prepare_name(*generic, size).ok().filter(accept))
        })
        .or_else(|| {
            resolver
                .prepare_generic_application(size)
                .ok()
                .filter(accept)
        })
}

/// Lookup names for one task or Start name, most specific first: the raw
/// name, its lowercase, then the segment after the last `.` (`WM_CLASS`
/// `mini.xterm` yields `xterm`), lowercased. Path-like names yield the raw
/// path, then the file stem (and its lowercase). Empty and duplicate names drop.
#[must_use]
pub fn icon_name_candidates(name: &str) -> Vec<String> {
    candidate_names(name).map(Cow::into_owned).collect()
}

/// Allocation-free candidate order shared by the resolver and the public `Vec` view. Only the
/// lowercase forms that are actually reached allocate, so a resolve that hits the raw name (the
/// common case) builds no throwaway `String`s and no candidate `Vec`.
pub(crate) fn candidate_names(name: &str) -> impl Iterator<Item = Cow<'_, str>> {
    let raw = name.trim();
    // Path-like `Icon=` values (absolute or relative) are file paths, not
    // themed names: the segment after the last `.` is the file extension
    // (`png`), never an icon or WM_CLASS name, and lowercasing the whole
    // path could name a different file. Their only themed fallback is the
    // file stem (`/usr/share/pixmaps/firefox.png` -> `firefox`).
    let is_path = raw.contains('/');
    let class_segment = if is_path {
        let file = raw.trim_end_matches('/').rsplit('/').next().unwrap_or(raw);
        file.rsplit_once('.')
            .map_or(file, |(stem, _extension)| stem)
    } else {
        raw.rsplit('.').next().unwrap_or(raw)
    };
    let lowered_raw = if is_path {
        Cow::Borrowed(raw)
    } else {
        lowercase_if_needed(raw)
    };
    let lowered_class = lowercase_if_needed(class_segment);
    let mut candidates: [Option<Cow<'_, str>>; 4] = [None, None, None, None];
    let mut len = 0_usize;
    for candidate in [
        Cow::Borrowed(raw),
        lowered_raw,
        Cow::Borrowed(class_segment),
        lowered_class,
    ] {
        if candidate.is_empty()
            || candidates[..len]
                .iter()
                .flatten()
                .any(|seen| seen.as_ref() == candidate.as_ref())
        {
            continue;
        }
        candidates[len] = Some(candidate);
        len += 1;
    }
    candidates.into_iter().flatten()
}

/// ASCII-lowercases `s`, allocating only when it contains an uppercase byte.
fn lowercase_if_needed(s: &str) -> Cow<'_, str> {
    if s.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(s.to_ascii_lowercase())
    } else {
        Cow::Borrowed(s)
    }
}

/// Generic application glyph used when an application name misses. Brand
/// artwork is still rejected by `is_brand_fallback`.
pub const GENERIC_APP_ICON: &str = "application-x-executable";
/// Themed generic application names tried, in order, after the requested name
/// misses and before the bundled glyph. `applications-other` leads because it is
/// the application-category generic; `application-x-executable` is a mimetype
/// icon that many themes (breeze among them) ship, so it would win over the
/// application-category icon if listed first. Themes vary in which of these they
/// ship; the lookup follows theme inheritance and pixmaps like any other name.
const GENERIC_APP_ICONS: &[&str] = &[
    "applications-other",
    GENERIC_APP_ICON,
    "application-default-icon",
];
/// Bound on visible requests waiting for worker queue capacity.
const RETRY_CAP: usize = 64;
/// Upper bound on coalesced in-flight keys per target. A slot holds a handful of name and size
/// variants at once; the cap only bites if worker replies stall, and bounds both the per-target
/// `Vec` and the worker queue a repeated reprojection of an over-cap key could otherwise feed.
const PENDING_PER_TARGET_CAP: usize = 32;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconTarget {
    StartSlot(u8),
    TaskSlot(u8),
    DockSlot(u8),
    LauncherSlot(u8),
    TraySlot(u8),
    /// Alt+Tab switcher row, 1-based like its node id `switcher-row-{n}-icon`.
    SwitcherRow(u8),
    /// Dock window-preview card, 0-based; node id `dock-preview-card-{n+1}-icon`.
    DockPreview(u8),
}

/// Target for background Start prefetch. Its `StartSlot` index is past every Start slot, so
/// `target_in_range` keeps it cache-only: the reply fills the raster cache and never binds a node.
pub const START_PREFETCH_TARGET: IconTarget = IconTarget::StartSlot(u8::MAX);

#[derive(Debug, Clone)]
pub struct IconRequest {
    pub target: IconTarget,
    pub generation: u64,
    pub name: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependentSurface {
    Panel,
    Dock,
    DockPreview,
    Start,
    Launcher,
    Switcher,
}

#[derive(Debug)]
pub struct IconResult {
    pub target: IconTarget,
    pub generation: u64,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub raster: Option<Rgb8Raster>,
}

/// Work items for the loader worker. Theme changes ride the same bounded
/// queue so they apply in order with the requests that follow them.
#[derive(Debug, Clone)]
pub enum WorkerMsg {
    Icon(IconRequest),
    Theme(String),
    /// The rebuild thread published an index. The worker applies it on receipt.
    IndexReady,
}

/// Sender the rebuild hook uses for [`WorkerMsg::IndexReady`]. Emptied by [`IconLoader`]'s drop.
type IndexNotifier = Arc<Mutex<Option<SyncSender<WorkerMsg>>>>;

/// Drops the hook's sender, so the worker's queue disconnects once the loader's own sender is gone
/// too. The hook lives on the rebuild thread, which the worker joins, so it would otherwise keep
/// the worker's `recv` open forever. Never blocks and cannot lose a message on a full queue.
fn release_index_notifier(slot: &IndexNotifier) {
    let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
    drop(guard.take());
}

/// Pending icon keys grouped by target. A visible slot reprojects often and re-requests the same
/// key, so the coalescing probe must not scan every in-flight icon for every request. Most targets
/// hold one key, making the probe a single-entry comparison instead of an O(pending) name walk.
#[derive(Default)]
struct PendingSet {
    by_target: HashMap<IconTarget, Vec<(String, u32, u32)>, BuildHasherDefault<TargetHasher>>,
}

/// FNV-1a hasher for the five-variant [`IconTarget`] key. The map holds a handful of one-byte
/// keys, so the default `SipHash` costs more than the single-entry compare it guards.
struct TargetHasher(u64);

impl Default for TargetHasher {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Hasher for TargetHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

impl PendingSet {
    fn contains(&self, target: IconTarget, name: &str, width: u32, height: u32) -> bool {
        self.by_target.get(&target).is_some_and(|entries| {
            entries
                .iter()
                .any(|(known, w, h)| *w == width && *h == height && known == name)
        })
    }

    /// Whether any key is in flight for `target`. Empty entries are removed, so presence suffices.
    fn has_target(&self, target: IconTarget) -> bool {
        self.by_target.contains_key(&target)
    }

    /// Tracks `req` and returns `true`, or returns `false` when the target is at the cap. A cap
    /// hit means the request must not be sent: the key is untracked, so its reply could not clear
    /// it and every reprojection would enqueue another duplicate resolve for the same target.
    fn insert(&mut self, req: &IconRequest) -> bool {
        let entries = self.by_target.entry(req.target).or_default();
        if entries.len() >= PENDING_PER_TARGET_CAP {
            return false;
        }
        entries.push((req.name.clone(), req.width, req.height));
        true
    }

    fn remove(&mut self, target: IconTarget, name: &str, width: u32, height: u32) {
        let now_empty = if let Some(entries) = self.by_target.get_mut(&target) {
            if let Some(index) = entries
                .iter()
                .position(|(known, w, h)| *w == width && *h == height && known == name)
            {
                entries.swap_remove(index);
            }
            entries.is_empty()
        } else {
            false
        };
        if now_empty {
            self.by_target.remove(&target);
        }
    }

    fn clear(&mut self) {
        self.by_target.clear();
    }

    fn is_empty(&self) -> bool {
        self.by_target.is_empty()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.by_target.values().map(Vec::len).sum()
    }
}

pub struct IconLoader {
    req_tx: SyncSender<WorkerMsg>,
    index_notifier: IndexNotifier,
    res_rx: Receiver<IconResult>,
    wake_reader: UnixStream,
    /// Shared with the worker's [`WakeWriter`]: set while a wake byte is unread in the pipe.
    /// [`Self::wake_drain`] clears it before reading.
    wake_armed: Arc<AtomicBool>,
    /// Request-invalidation epoch, not the theme generation: bumped on a theme
    /// switch and when an index swap is observed, so in-flight replies go stale.
    generation: u64,
    pending: PendingSet,
    pub queue_full_drops: u64,
    pub stale_drops: u64,
    pub results_applied: u64,
    pub high_enqueued: u64,
    /// Repeated requests for a key already pending (target + name + size). This is the only
    /// counter published as `shell.icon.coalesced`: one worker resolve per key.
    pub coalesced: u64,
    /// Requests dropped because their target already held `PENDING_PER_TARGET_CAP` keys in
    /// flight. Kept apart from [`Self::coalesced`] because nothing was deduped: the key was
    /// never tracked, and it is re-requested once a slot frees. Published separately as
    /// `shell.icon.cap_deferred`.
    pub cap_deferred: u64,
    /// Visible requests refused by a full worker queue; their keys stay
    /// pending and are re-issued by `flush_retries` on the next drain.
    retry: Vec<IconRequest>,
    /// Current Flame `iconTheme` preference; `set_theme` no-ops when unchanged.
    theme: String,
    /// Theme change refused by a full queue; re-sent by `flush_retries`.
    theme_outbox: Option<String>,
    /// Replies sent to the worker that have not been received yet (any generation). While it is
    /// zero and no key is pending, `drain_ready` can skip the wake read and the channel probe. A
    /// theme switch keeps stale replies counted until they drain.
    replies_outstanding: usize,
    /// Snapshot of the canonical icon theme generation after the worker's last
    /// index swap. It crosses to the main thread, which has no resolver access.
    index_epoch: Arc<AtomicU64>,
    /// Last canonical generation this side acted on; `observe_index_change`
    /// compares against it.
    seen_index_epoch: u64,
    /// Start app icons outside the visible window, nearest the window first. `pump_prefetch`
    /// sends one at a time, so the queue trickles through the worker behind visible requests.
    prefetch: VecDeque<String>,
    /// Device-pixel edge the queued prefetch icons are requested at.
    prefetch_px: u32,
}

impl Drop for IconLoader {
    fn drop(&mut self) {
        // Releasing the hook's sender lets the worker's `recv` fail once this loader's `req_tx`
        // drops with the struct. The worker exits after any job in progress; it is not joined, so
        // the UI thread never waits on an icon resolve.
        release_index_notifier(&self.index_notifier);
    }
}

impl IconLoader {
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Observes a swap of the worker's icon index since the last call. On a swap it starts a new
    /// request epoch, the same contract as a theme switch: in-flight replies from the old index go
    /// stale and every view re-requests under the new one. Returns `true` once per swap. A tick
    /// with no swap costs one atomic load.
    pub fn observe_index_change(&mut self) -> bool {
        let current = self.index_epoch.load(Ordering::Acquire);
        if current == self.seen_index_epoch {
            return false;
        }
        self.seen_index_epoch = current;
        self.bump_generation();
        true
    }

    /// Whether a request for this exact key is queued or awaiting its reply. A visible row
    /// re-projects often; while this key is in flight its placeholder is already on the node.
    #[must_use]
    pub fn is_pending(&self, target: IconTarget, name: &str, width: u32, height: u32) -> bool {
        self.pending.contains(target, name, width, height)
    }

    /// Returns `None` when the wake pipe or worker thread cannot be created
    /// (fd or thread exhaustion). Callers keep running without icons instead
    /// of losing the desktop session to a panic.
    #[must_use]
    pub fn spawn(packaged_root: std::path::PathBuf, theme: String) -> Option<Self> {
        let (req_tx, req_rx) = sync_channel::<WorkerMsg>(16);
        let initial_theme = theme.clone();
        // The rebuild hook queues `IndexReady` through this slot; the loader's drop empties it.
        let index_notifier: IndexNotifier = Arc::new(Mutex::new(Some(req_tx.clone())));
        let hook_notifier = Arc::clone(&index_notifier);
        let (res_tx, res_rx) = sync_channel::<IconResult>(16);
        let (wake_reader, wake_stream) = UnixStream::pair().ok()?;
        wake_reader.set_nonblocking(true).ok()?;
        // Nonblocking as well: a worker parked on a full wake pipe would stall every icon reply.
        wake_stream.set_nonblocking(true).ok()?;
        let wake_armed = Arc::new(AtomicBool::new(false));
        let mut wake_writer = WakeWriter {
            stream: wake_stream,
            armed: Arc::clone(&wake_armed),
        };
        // Bumped by the worker on every index swap; the main thread observes it in `observe_index_change`.
        let index_epoch = Arc::new(AtomicU64::new(0));
        let worker_epoch = Arc::clone(&index_epoch);
        let spawned = std::thread::Builder::new()
            .name("shell-icon-loader".to_owned())
            .spawn(move || {
                let _ = flamewm_session_core::diagnostics::guard("shell-icons", move || {
                    flamewm_integrations_linux::background::lower_current_thread();
                    // The resolver (theme index scan, several MB) is built on the first icon
                    // request, not at thread start: the notification host spawns its loader at
                    // connect only to own a registrable wake fd, and a shell whose toasts never
                    // carry a named icon must not pay for a second index.
                    let mut packaged_root = packaged_root;
                    let mut theme_name = initial_theme;
                    let mut resolver: Option<IconResolver> = None;
                    // Index changes are watched by the rebuild thread (inotify, with a stat fallback)
                    // and come back as `IndexReady` messages through the hook. Nothing here runs on
                    // a timer: the worker sleeps in `recv` until work or a published index arrives.
                    let rebuilder = ThemeRebuilder::with_notify(
                        None,
                        Some(Box::new(move || {
                            let slot = hook_notifier.lock().unwrap_or_else(PoisonError::into_inner);
                            if let Some(tx) = slot.as_ref() {
                                let _ = tx.try_send(WorkerMsg::IndexReady);
                            }
                        })),
                    );
                    while let Ok(msg) = req_rx.recv() {
                        if let Some(resolver) = resolver.as_mut() {
                            apply_ready_index(
                                resolver,
                                &rebuilder,
                                &worker_epoch,
                                &mut wake_writer,
                            );
                        }
                        let req = match msg {
                            WorkerMsg::Icon(req) => req,
                            // Off the UI thread: the index scan runs here.
                            WorkerMsg::Theme(name) => {
                                match resolver.as_mut() {
                                    Some(resolver) => {
                                        // A changed theme installs a new index: watch that one.
                                        if resolver.set_preferred_theme(Some(&name)) {
                                            rebuilder.adopt(Arc::clone(resolver.shared_index()));
                                        }
                                    }
                                    None => theme_name = name,
                                }
                                continue;
                            }
                            WorkerMsg::IndexReady => continue,
                        };
                        let resolver = resolver.get_or_insert_with(|| {
                            let created = IconResolver::from_environment_with_theme(
                                std::mem::take(&mut packaged_root),
                                0,
                                Some(&theme_name),
                            );
                            // Arms the watch on the first index. Later changes arrive as results.
                            rebuilder.adopt(Arc::clone(created.shared_index()));
                            created
                        });
                        // Generic app miss must never rasterize brand artwork:
                        // no empty-name retry (it resolves to the brand
                        // fallback) and any brand fallback raster is dropped to
                        // None. Miss -> caller keeps last valid or the
                        // transparent empty placeholder. Applies to every
                        // request type/role uniformly.
                        let size = IconSize::new(req.width, req.height);
                        let raster = resolve_icon_raster(resolver, &req.name, size);
                        let res = IconResult {
                            target: req.target,
                            generation: req.generation,
                            name: req.name,
                            width: req.width,
                            height: req.height,
                            raster,
                        };
                        // Blocking send: a dropped result left its key pending
                        // forever. Only a closed receiver ends the worker.
                        if res_tx.send(res).is_err() {
                            break;
                        }
                        wake_writer.notify();
                    }
                });
            });
        if spawned.is_err() {
            #[allow(clippy::items_after_statements)]
            static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
            if WARNED.set(()).is_ok() {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: icon worker could not start; the shell runs without themed icons"
                );
            }
            return None;
        }
        Some(Self {
            req_tx,
            index_notifier,
            res_rx,
            wake_reader,
            wake_armed,
            generation: 1,
            pending: PendingSet::default(),
            queue_full_drops: 0,
            stale_drops: 0,
            results_applied: 0,
            high_enqueued: 0,
            coalesced: 0,
            cap_deferred: 0,
            retry: Vec::new(),
            theme,
            theme_outbox: None,
            replies_outstanding: 0,
            index_epoch,
            seen_index_epoch: 0,
            prefetch: VecDeque::new(),
            prefetch_px: 1,
        })
    }

    /// Live `iconTheme` change. Starts a new icon generation (old results
    /// are dropped as stale, in-flight keys are forgotten so Start/taskbar
    /// re-request under the new theme). The worker rebuilds its index in
    /// queue order. No-op when the preference is unchanged.
    /// Returns `true` when the preference changed.
    pub fn set_theme(&mut self, theme: &str) -> bool {
        if theme == self.theme {
            return false;
        }
        theme.clone_into(&mut self.theme);
        self.bump_generation();
        self.theme_outbox = Some(theme.to_owned());
        self.flush_theme();
        true
    }

    fn flush_theme(&mut self) {
        let Some(theme) = self.theme_outbox.take() else {
            return;
        };
        match self.req_tx.try_send(WorkerMsg::Theme(theme)) {
            Ok(()) => {}
            Err(TrySendError::Full(WorkerMsg::Theme(theme))) => self.theme_outbox = Some(theme),
            Err(error) => flamewm_api::diag_eprintln!("shell: icon theme update not sent: {error}"),
        }
    }

    /// Advances the icon generation and forgets every in-flight key: their replies carry the old
    /// generation (dropped as stale) and a view re-requests each visible slot under the new one.
    /// Keeping the keys would strand them, since a stale reply no longer clears them, and would
    /// suppress the re-request as a false coalesce.
    fn bump_generation(&mut self) {
        self.pending.clear();
        self.retry.clear();
        self.generation = self.generation.wrapping_add(1).max(1);
    }

    /// Non-blocking request; queue-full, already-pending (target + icon key)
    /// and over-cap-target requests are dropped and counted. Pending dedupe
    /// keeps one worker resolve per key; the result drain caches by key and
    /// marks only dependent surfaces. `coalesced` counts only deduped
    /// repeats; `cap_deferred` counts per-target cap suppressions.
    pub fn request(&mut self, target: IconTarget, name: &str, width: u32, height: u32) {
        self.high_enqueued = self.high_enqueued.saturating_add(1);
        // Probe the pending set by reference: a repeated request for a still-visible slot is
        // the common case (views reproject often) and must not allocate a throwaway key.
        if self.pending.contains(target, name, width, height) {
            // The published `shell.icon.coalesced` metric counts only these deduped repeats: the
            // key is already pending, so no second worker resolve is queued for it.
            self.coalesced = self.coalesced.saturating_add(1);
            return;
        }
        let req = IconRequest {
            target,
            generation: self.generation,
            name: name.to_owned(),
            width,
            height,
        };
        if !self.pending.insert(&req) {
            // The target already holds the cap in flight: dropping keeps the pending set (and so
            // the worker queue) bounded. A queued sibling reply still reaches the caller through
            // the binding/pending path, and this key is re-requested once a slot frees. Counted
            // separately from dedupe so `shell.icon.coalesced` keeps one meaning.
            self.cap_deferred = self.cap_deferred.saturating_add(1);
            return;
        }
        flamewm_integrations_linux::icon_service::note_icon_request();
        self.submit(req);
    }

    /// Replaces the background Start queue with `names`, requested at `px` device pixels. Start
    /// projections pass the rows outside the visible window, nearest first, so the queue follows
    /// scrolling, category and search changes. Sends nothing by itself: `pump_prefetch` does.
    pub fn set_prefetch(&mut self, names: Vec<String>, px: u32) {
        self.prefetch.clear();
        self.prefetch.extend(names);
        self.prefetch_px = px.max(1);
    }

    /// Sends the next queued prefetch icon when none is in flight. `is_cached(name, px)` skips
    /// rasters already held. Exactly one prefetch resolve is outstanding at a time, and each
    /// reply's drain calls this again, so background work never floods the worker queue ahead
    /// of visible requests and never spins: an empty queue costs one set lookup.
    pub fn pump_prefetch(&mut self, is_cached: impl Fn(&str, u32) -> bool) {
        if self.pending.has_target(START_PREFETCH_TARGET) {
            return;
        }
        let px = self.prefetch_px;
        while let Some(name) = self.prefetch.pop_front() {
            if is_cached(&name, px) {
                continue;
            }
            self.request(START_PREFETCH_TARGET, &name, px, px);
            return;
        }
    }

    /// Holds a request that could not be sent now. Its key stays pending so duplicate requests
    /// coalesce; a full hold list releases the key instead.
    fn park(&mut self, req: IconRequest) {
        if self.retry.len() < RETRY_CAP {
            self.retry.push(req);
        } else {
            self.pending
                .remove(req.target, &req.name, req.width, req.height);
        }
    }

    fn submit(&mut self, req: IconRequest) {
        // A theme change still waiting for queue room must reach the worker first. Sent now, this
        // request would resolve under the old theme while carrying the new generation, and the
        // wrong raster would be kept as current.
        self.flush_theme();
        if self.theme_outbox.is_some() {
            self.park(req);
            return;
        }
        match self.req_tx.try_send(WorkerMsg::Icon(req)) {
            Ok(()) => self.replies_outstanding += 1,
            Err(TrySendError::Full(WorkerMsg::Icon(returned))) => {
                self.queue_full_drops = self.queue_full_drops.saturating_add(1);
                self.park(returned);
            }
            Err(TrySendError::Disconnected(WorkerMsg::Icon(returned))) => {
                // Worker is gone: clear the key so it is never stranded.
                self.queue_full_drops = self.queue_full_drops.saturating_add(1);
                self.pending.remove(
                    returned.target,
                    &returned.name,
                    returned.width,
                    returned.height,
                );
            }
            Err(error) => flamewm_api::diag_eprintln!("shell: icon request not sent: {error}"),
        }
    }

    /// Re-issues refused requests. Stale-generation entries are discarded
    /// and their keys released.
    fn flush_retries(&mut self) {
        self.flush_theme();
        // Requests held behind a theme change that is still unsent wait for it.
        if self.theme_outbox.is_some() {
            return;
        }
        for req in std::mem::take(&mut self.retry) {
            if req.generation != self.generation {
                self.pending
                    .remove(req.target, &req.name, req.width, req.height);
                continue;
            }
            match self.req_tx.try_send(WorkerMsg::Icon(req)) {
                Ok(()) => self.replies_outstanding += 1,
                Err(TrySendError::Full(WorkerMsg::Icon(returned))) => self.retry.push(returned),
                Err(TrySendError::Disconnected(WorkerMsg::Icon(returned))) => {
                    self.pending.remove(
                        returned.target,
                        &returned.name,
                        returned.width,
                        returned.height,
                    );
                }
                Err(error) => flamewm_api::diag_eprintln!("shell: icon retry not sent: {error}"),
            }
        }
    }

    /// Drain ready results; stale generations are dropped and counted.
    /// Ready keys leave the pending set so a later view change can re-queue.
    pub fn drain_ready(&mut self) -> Vec<IconResult> {
        // Steady state once every visible icon is applied: no key is pending, no retry or
        // theme is queued and no reply is still in flight. The tick then does no wake `read`,
        // no retry flush and no channel probe; the FD path still drains the wake pipe on its
        // own wake. A theme switch leaves stale replies counted, keeping this open until they
        // are consumed.
        if self.pending.is_empty()
            && self.retry.is_empty()
            && self.theme_outbox.is_none()
            && self.replies_outstanding == 0
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        let _ = self.wake_drain();
        self.flush_retries();
        loop {
            match self.res_rx.try_recv() {
                Ok(res) => {
                    self.replies_outstanding = self.replies_outstanding.saturating_sub(1);
                    // A stale reply must not clear a key: the key was re-inserted under the
                    // current generation by the theme-switch re-request, and only its own
                    // reply may release it.
                    if res.generation != self.generation {
                        self.stale_drops = self.stale_drops.saturating_add(1);
                        continue;
                    }
                    self.pending
                        .remove(res.target, &res.name, res.width, res.height);
                    flamewm_integrations_linux::icon_service::observe_icon_raster(
                        res.raster.is_some(),
                    );
                    out.push(res);
                }
                // Empty: nothing queued now. Disconnected: the worker is gone, so no reply
                // can still arrive; a stuck counter would otherwise keep this path awake.
                // Release the keys it never answered so callers stop waiting for an icon
                // that cannot come, and say so once instead of failing silently.
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.replies_outstanding = 0;
                    self.pending.clear();
                    self.retry.clear();
                    #[allow(clippy::items_after_statements)]
                    static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
                    if WARNED.set(()).is_ok() {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: icon worker stopped; icons keep their placeholders"
                        );
                    }
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
            }
        }
        self.results_applied = self
            .results_applied
            .saturating_add(u64::try_from(out.len()).unwrap_or(u64::MAX));
        out
    }

    #[must_use]
    pub fn wake_fd(&self) -> std::os::unix::io::RawFd {
        use std::os::unix::io::AsRawFd;
        self.wake_reader.as_raw_fd()
    }

    /// Drains wake bytes. Returns `false` when the writer side is gone: EOF is the only signal a
    /// dead worker gives, and the reactor must stop watching the fd instead of spinning on it.
    #[must_use]
    pub fn wake_drain(&self) -> bool {
        use std::io::Read;
        // Clear the flag before reading: a wake written after this point sees it clear and
        // writes a fresh byte, so no wake is lost.
        self.wake_armed.store(false, Ordering::Release);
        // The reader is set nonblocking once in `spawn`; re-arming it per tick was one fcntl
        // syscall on every shell wake, including idle ticks with no icon traffic.
        // One read drains a whole burst of one-byte wake writes.
        let mut buf = [0u8; 256];
        loop {
            match (&self.wake_reader).read(&mut buf) {
                Ok(0) => return false,
                Ok(_) => {}
                Err(_) => return true,
            }
        }
    }

    /// Dependent surfaces for one icon result: Start slots repaint the
    /// submenu, task and tray slots repaint the panel. Callers reproject only these.
    #[must_use]
    pub fn dependent_surface(target: IconTarget) -> DependentSurface {
        match target {
            IconTarget::StartSlot(_) => DependentSurface::Start,
            IconTarget::LauncherSlot(_) => DependentSurface::Launcher,
            IconTarget::TaskSlot(_) | IconTarget::TraySlot(_) => DependentSurface::Panel,
            IconTarget::DockSlot(_) => DependentSurface::Dock,
            IconTarget::DockPreview(_) => DependentSurface::DockPreview,
            IconTarget::SwitcherRow(_) => DependentSurface::Switcher,
        }
    }
}

/// True when a worker raster is brand artwork that a generic app miss
/// must never show. Covers the packaged brand fallback path and the
/// explicit brand names; other packaged/system hits pass through.
fn is_brand_fallback(raster: &Rgb8Raster) -> bool {
    raster.source.ends_with("flamewm-icon.svg") || raster.source.ends_with("flamewm-start.svg")
}

/// Loader with no worker thread: requests queue on the returned receiver and `is_pending`
/// reports them. For view tests that check what a paint asked for.
#[cfg(test)]
pub(crate) fn test_loader() -> (IconLoader, Receiver<WorkerMsg>) {
    let (req_tx, req_rx) = sync_channel::<WorkerMsg>(16);
    let (_res_tx, res_rx) = sync_channel::<IconResult>(16);
    let (wake_reader, _wake_writer) = UnixStream::pair().expect("wake pair");
    let loader = IconLoader {
        req_tx,
        index_notifier: Arc::new(Mutex::new(None)),
        res_rx,
        wake_reader,
        wake_armed: Arc::new(AtomicBool::new(false)),
        generation: 1,
        pending: PendingSet::default(),
        queue_full_drops: 0,
        stale_drops: 0,
        results_applied: 0,
        high_enqueued: 0,
        coalesced: 0,
        cap_deferred: 0,
        retry: Vec::new(),
        theme: String::new(),
        theme_outbox: None,
        replies_outstanding: 0,
        index_epoch: Arc::new(AtomicU64::new(0)),
        seen_index_epoch: 0,
        prefetch: VecDeque::new(),
        prefetch_px: 1,
    };
    (loader, req_rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root")
            .to_path_buf()
    }

    #[test]
    fn wake_writer_coalesces_a_burst_into_one_byte() {
        use std::io::Read;
        let (reader, writer) = UnixStream::pair().expect("wake pair");
        reader.set_nonblocking(true).expect("nonblocking reader");
        writer.set_nonblocking(true).expect("nonblocking writer");
        let armed = Arc::new(AtomicBool::new(false));
        let mut wake = WakeWriter {
            stream: writer,
            armed: Arc::clone(&armed),
        };
        for _ in 0..1_000 {
            wake.notify();
        }
        let mut buf = [0u8; 256];
        assert_eq!((&reader).read(&mut buf).expect("one wake byte"), 1);
        assert!(
            (&reader).read(&mut buf).is_err(),
            "the burst leaves exactly one byte"
        );
        // The reader clears the flag before draining, so the next reply writes again.
        armed.store(false, Ordering::Release);
        wake.notify();
        assert_eq!((&reader).read(&mut buf).expect("next wake"), 1);
    }

    #[test]
    fn full_wake_pipe_refuses_the_write_without_blocking() {
        use std::io::Read;
        let (reader, writer) = UnixStream::pair().expect("wake pair");
        reader.set_nonblocking(true).expect("nonblocking reader");
        writer.set_nonblocking(true).expect("nonblocking writer");
        let mut wake = WakeWriter {
            stream: writer,
            armed: Arc::new(AtomicBool::new(false)),
        };
        // Clearing the flag before each notify forces a real write every time, until the pipe
        // refuses one. The loop returning at all proves the worker side never blocks.
        for _ in 0..100_000 {
            wake.armed.store(false, Ordering::Release);
            wake.notify();
        }
        let mut buf = [0u8; 4096];
        let mut drained = 0usize;
        loop {
            match (&reader).read(&mut buf) {
                Ok(count) if count > 0 => drained += count,
                _ => break,
            }
        }
        assert!(drained > 0, "the reader still sees the queued wake bytes");
    }

    #[test]
    fn icon_name_candidates_try_raw_then_lowercase_then_class_segment() {
        assert_eq!(
            icon_name_candidates("mini.xterm"),
            vec!["mini.xterm".to_owned(), "xterm".to_owned()]
        );
        assert_eq!(
            icon_name_candidates("XTerm"),
            vec!["XTerm".to_owned(), "xterm".to_owned()]
        );
        assert_eq!(icon_name_candidates("  "), Vec::<String>::new());
    }

    #[test]
    fn releasing_the_notifier_disconnects_the_worker_queue_without_blocking() {
        use std::sync::mpsc::RecvTimeoutError;
        use std::time::Duration;
        // A full queue: the release must not wait for room, and the queued message still arrives.
        let (tx, rx) = sync_channel::<WorkerMsg>(1);
        tx.try_send(WorkerMsg::IndexReady).expect("queue has room");
        let slot: IndexNotifier = Arc::new(Mutex::new(Some(tx)));
        // The rebuild hook's clone of the slot outlives the release.
        let hook_clone = Arc::clone(&slot);
        release_index_notifier(&slot);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1)),
            Ok(WorkerMsg::IndexReady)
        ));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1)),
            Err(RecvTimeoutError::Disconnected)
        ));
        drop(hook_clone);
    }

    #[test]
    fn wm_class_segment_resolves_to_installed_theme_icon() {
        let themes = std::env::temp_dir().join(format!("flamewm-wmclass-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&themes);
        let icons = themes.join("icons/breeze/16x16/apps");
        std::fs::create_dir_all(&icons).expect("theme dir");
        std::fs::write(
            themes.join("icons/breeze/index.theme"),
            "[Icon Theme]\nDirectories=16x16/apps\n\n[16x16/apps]\nSize=16\nType=Fixed\n",
        )
        .expect("index.theme");
        let mut bytes = b"P6\n1 1\n255\n".to_vec();
        bytes.extend_from_slice(&[10, 200, 10]);
        std::fs::write(icons.join("xterm.ppm"), bytes).expect("xterm icon");
        let mut resolver = IconResolver::new(
            workspace_root(),
            vec!["Breeze".to_owned()],
            vec![themes.clone()],
            0,
        );
        let raster = resolve_icon_raster(&mut resolver, "mini.xterm", IconSize::new(16, 16))
            .expect("WM_CLASS segment must resolve");
        let _ = std::fs::remove_dir_all(&themes);
        assert!(
            raster.source.ends_with("xterm.ppm"),
            "got {}",
            raster.source
        );
    }

    #[test]
    fn missing_app_icon_falls_back_to_the_themed_generic_application_icon() {
        let themes = std::env::temp_dir().join(format!(
            "flamewm-generic-app-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&themes);
        let icons = themes.join("icons/breeze/16x16/apps");
        std::fs::create_dir_all(&icons).expect("theme dir");
        std::fs::write(
            themes.join("icons/breeze/index.theme"),
            "[Icon Theme]\nDirectories=16x16/apps\n\n[16x16/apps]\nSize=16\nType=Fixed\n",
        )
        .expect("index.theme");
        // Only the theme ships the generic role here (the packaged assets do not),
        // so the miss must take the themed lookup - inheritance and pixmaps follow
        // the same shared index - instead of dropping straight to the bundled glyph.
        let mut bytes = b"P6\n1 1\n255\n".to_vec();
        bytes.extend_from_slice(&[200, 10, 10]);
        std::fs::write(icons.join("application-x-executable.ppm"), bytes).expect("generic icon");
        let mut resolver = IconResolver::new(
            workspace_root(),
            vec!["Breeze".to_owned()],
            vec![themes.clone()],
            0,
        );
        let raster = resolve_icon_raster(&mut resolver, "ks-menu-missing", IconSize::new(16, 16))
            .expect("a missing launcher icon must still resolve");
        let _ = std::fs::remove_dir_all(&themes);
        assert!(
            raster.source.ends_with("application-x-executable.ppm"),
            "themed generic application icon expected, got {}",
            raster.source
        );
    }

    #[test]
    fn missing_app_icon_prefers_applications_other_over_mimetype_generic() {
        let themes = std::env::temp_dir().join(format!(
            "flamewm-generic-order-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&themes);
        let icons = themes.join("icons/breeze/16x16/apps");
        std::fs::create_dir_all(&icons).expect("theme dir");
        std::fs::write(
            themes.join("icons/breeze/index.theme"),
            "[Icon Theme]\nDirectories=16x16/apps\n\n[16x16/apps]\nSize=16\nType=Fixed\n",
        )
        .expect("index.theme");
        // Both generics ship, as in breeze and MacTahoe: the application-category
        // icon must win over the mimetype icon `application-x-executable`.
        for name in ["application-x-executable", "applications-other"] {
            let mut bytes = b"P6\n1 1\n255\n".to_vec();
            bytes.extend_from_slice(&[200, 10, 10]);
            std::fs::write(icons.join(format!("{name}.ppm")), bytes).expect("generic icon");
        }
        let mut resolver = IconResolver::new(
            workspace_root(),
            vec!["Breeze".to_owned()],
            vec![themes.clone()],
            0,
        );
        let raster = resolve_icon_raster(&mut resolver, "ks-menu-missing", IconSize::new(16, 16))
            .expect("a missing launcher icon must still resolve");
        let _ = std::fs::remove_dir_all(&themes);
        assert!(
            raster.source.ends_with("applications-other.ppm"),
            "applications-other expected ahead of application-x-executable, got {}",
            raster.source
        );
    }

    #[test]
    fn task_icon_miss_with_empty_theme_still_yields_bundled_glyph() {
        let themes =
            std::env::temp_dir().join(format!("flamewm-empty-theme-{}", std::process::id()));
        std::fs::create_dir_all(&themes).expect("empty theme dir");
        let mut resolver = IconResolver::new(workspace_root(), Vec::new(), vec![themes], 0);
        let size = IconSize::new(25, 25);
        for _ in 0..2 {
            let raster = resolve_icon_raster(&mut resolver, "mini.xterm", size)
                .expect("task miss must resolve to the bundled glyph, not stay empty");
            assert!(
                raster.source.ends_with("application-x-executable.svg"),
                "bundled generic glyph expected, got {}",
                raster.source
            );
        }
    }

    #[test]
    fn refresh_icon_index_advances_generation_when_watch_mtime_is_stale() {
        use flamewm_integrations_linux::IconLookupIndex;
        use std::collections::HashMap;
        let root = std::env::temp_dir().join(format!(
            "flamewm-loader-refresh-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("watch root");
        let mut index = IconLookupIndex::new(
            vec![root.clone()],
            Vec::new(),
            HashMap::new(),
            HashMap::new(),
            3,
        );
        index.mark_watch_stale();
        let mut resolver = IconResolver::from_shared_index(
            root.clone(),
            Vec::new(),
            Vec::new(),
            3,
            std::sync::Arc::new(index),
        );
        let rebuilder = ThemeRebuilder::new();
        // The check runs off-thread: poll (bounded) until the swap lands.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut first = false;
        while !first && std::time::Instant::now() < deadline {
            first = refresh_icon_index(&mut resolver, &rebuilder);
            if !first {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        let second = refresh_icon_index(&mut resolver, &rebuilder);
        let _ = std::fs::remove_dir_all(&root);
        assert!(first, "stale watch mtime must swap in a rebuilt index");
        assert_eq!(resolver.theme_generation(), 4);
        assert_eq!(resolver.shared_index().generation, 4);
        assert!(!second, "second refresh inside 5s must be throttled");
    }

    #[test]
    fn pending_set_caps_each_target_and_keeps_other_targets_open() {
        let mut pending = PendingSet::default();
        let request = |target: IconTarget, index: usize| IconRequest {
            target,
            generation: 1,
            name: format!("icon-{index}"),
            width: 24,
            height: 24,
        };
        for index in 0..(PENDING_PER_TARGET_CAP + 8) {
            pending.insert(&request(IconTarget::TaskSlot(0), index));
        }
        assert_eq!(
            pending.len(),
            PENDING_PER_TARGET_CAP,
            "one target stops at the cap"
        );
        assert!(!pending.contains(IconTarget::TaskSlot(0), "icon-40", 24, 24));
        pending.insert(&request(IconTarget::DockSlot(1), 0));
        assert!(pending.contains(IconTarget::DockSlot(1), "icon-0", 24, 24));
        assert_eq!(
            pending.len(),
            PENDING_PER_TARGET_CAP + 1,
            "task at cap, plus one dock key"
        );
        pending.remove(IconTarget::TaskSlot(0), "icon-0", 24, 24);
        pending.insert(&request(IconTarget::TaskSlot(0), 99));
        assert!(pending.contains(IconTarget::TaskSlot(0), "icon-99", 24, 24));
        assert!(!pending.contains(IconTarget::TaskSlot(0), "icon-0", 24, 24));
    }

    #[test]
    fn request_channel_is_nonblocking_when_full() {
        let (tx, _rx) = sync_channel::<WorkerMsg>(1);
        tx.try_send(WorkerMsg::Icon(IconRequest {
            target: IconTarget::StartSlot(0),
            generation: 1,
            name: "a".to_owned(),
            width: 20,
            height: 20,
        }))
        .expect("first send fits");
        assert!(tx
            .try_send(WorkerMsg::Icon(IconRequest {
                target: IconTarget::StartSlot(1),
                generation: 1,
                name: "b".to_owned(),
                width: 20,
                height: 20,
            }))
            .is_err());
    }

    #[test]
    fn stale_generations_are_dropped() {
        let (req_tx, _req_rx) = sync_channel::<WorkerMsg>(16);
        let (res_tx, res_rx) = sync_channel::<IconResult>(16);
        let mut loader = loader_with_channels(req_tx, res_rx);
        loader.generation = 2;
        // Both replies below bypass `request`, so account for them explicitly; otherwise the
        // idle gate (no pending key, no outstanding reply) returns before reading them.
        loader.replies_outstanding = 2;
        res_tx
            .try_send(IconResult {
                target: IconTarget::TaskSlot(0),
                generation: 1,
                name: "old".to_owned(),
                width: 25,
                height: 25,
                raster: None,
            })
            .expect("queue stale");
        res_tx
            .try_send(IconResult {
                target: IconTarget::TaskSlot(1),
                generation: 2,
                name: "new".to_owned(),
                width: 25,
                height: 25,
                raster: None,
            })
            .expect("queue fresh");
        let ready = loader.drain_ready();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].name, "new");
        assert_eq!(loader.stale_drops, 1);
    }

    #[test]
    fn queue_full_drop_counts_without_blocking() {
        let (tx, _rx) = sync_channel::<WorkerMsg>(1);
        let (_res_tx, res_rx) = sync_channel::<IconResult>(16);
        let mut loader = loader_with_channels(tx.clone(), res_rx);
        tx.try_send(WorkerMsg::Icon(IconRequest {
            target: IconTarget::StartSlot(0),
            generation: 1,
            name: "fill".to_owned(),
            width: 20,
            height: 20,
        }))
        .expect("fill");
        loader.request(IconTarget::StartSlot(1), "y", 20, 20);
        assert_eq!(loader.queue_full_drops, 1);
    }

    #[test]
    fn brand_fallback_sources_are_rejected() {
        use flamewm_integrations_linux::icons::IconOrigin;
        for source in [
            "packaged/assets/web/flamewm-icon.svg",
            "x/assets/branding/flamewm-start.svg",
        ] {
            assert!(is_brand_fallback(&Rgb8Raster {
                source: source.into(),
                width: 20,
                height: 20,
                pixels: vec![1; 20 * 20 * 4].into(),
                origin: IconOrigin::PackagedFallback,
                fallback_reason: None,
            }));
        }
        assert!(!is_brand_fallback(&Rgb8Raster {
            source: "packaged/assets/web/breeze/folder.svg".into(),
            width: 20,
            height: 20,
            pixels: vec![1; 20 * 20 * 4].into(),
            origin: IconOrigin::PackagedBreeze,
            fallback_reason: None,
        }));
    }

    fn loader_with_channels(
        req_tx: SyncSender<WorkerMsg>,
        res_rx: Receiver<IconResult>,
    ) -> IconLoader {
        let (wake_reader, _w) = UnixStream::pair().expect("wake pair");
        IconLoader {
            req_tx,
            index_notifier: Arc::new(Mutex::new(None)),
            res_rx,
            wake_reader,
            wake_armed: Arc::new(AtomicBool::new(false)),
            generation: 1,
            pending: PendingSet::default(),
            queue_full_drops: 0,
            stale_drops: 0,
            results_applied: 0,
            high_enqueued: 0,
            coalesced: 0,
            cap_deferred: 0,
            retry: Vec::new(),
            theme: String::new(),
            theme_outbox: None,
            replies_outstanding: 0,
            index_epoch: Arc::new(AtomicU64::new(0)),
            seen_index_epoch: 0,
            prefetch: VecDeque::new(),
            prefetch_px: 1,
        }
    }

    #[test]
    fn undeliverable_request_clears_its_pending_key() {
        let (tx, rx) = sync_channel::<WorkerMsg>(4);
        drop(rx);
        let (_res_tx, res_rx) = sync_channel::<IconResult>(4);
        let mut loader = loader_with_channels(tx, res_rx);
        loader.request(IconTarget::TaskSlot(3), "gone", 24, 24);
        assert_eq!(loader.pending.len(), 0);
        assert_eq!(loader.retry.len(), 0);
    }

    #[test]
    fn drained_result_clears_pending_key() {
        let (tx, _rx) = sync_channel::<WorkerMsg>(4);
        let (res_tx, res_rx) = sync_channel::<IconResult>(4);
        let mut loader = loader_with_channels(tx, res_rx);
        loader.request(IconTarget::TaskSlot(0), "firefox", 24, 24);
        assert_eq!(loader.pending.len(), 1);
        res_tx
            .try_send(IconResult {
                target: IconTarget::TaskSlot(0),
                generation: 1,
                name: "firefox".to_owned(),
                width: 24,
                height: 24,
                raster: None,
            })
            .expect("queue result");
        assert_eq!(loader.drain_ready().len(), 1);
        assert_eq!(loader.pending.len(), 0);
    }

    #[test]
    fn refused_visible_request_is_retried_after_capacity_frees() {
        let (tx, rx) = sync_channel::<WorkerMsg>(1);
        let (_res_tx, res_rx) = sync_channel::<IconResult>(4);
        let mut loader = loader_with_channels(tx.clone(), res_rx);
        tx.try_send(WorkerMsg::Icon(IconRequest {
            target: IconTarget::StartSlot(0),
            generation: 1,
            name: "fill".to_owned(),
            width: 20,
            height: 20,
        }))
        .expect("fill");
        loader.request(IconTarget::StartSlot(1), "retry-me", 20, 20);
        assert_eq!(loader.retry.len(), 1);
        assert_eq!(loader.pending.len(), 1);
        assert!(rx.try_recv().is_ok());
        let _ = loader.drain_ready();
        assert_eq!(loader.retry.len(), 0);
        let WorkerMsg::Icon(reissued) = rx.try_recv().expect("retried request queued") else {
            panic!("expected icon request");
        };
        assert_eq!(reissued.name, "retry-me");
    }

    #[test]
    fn stale_retry_is_discarded_and_key_released() {
        let (tx, rx) = sync_channel::<WorkerMsg>(1);
        let (_res_tx, res_rx) = sync_channel::<IconResult>(4);
        let mut loader = loader_with_channels(tx.clone(), res_rx);
        tx.try_send(WorkerMsg::Icon(IconRequest {
            target: IconTarget::StartSlot(0),
            generation: 1,
            name: "fill".to_owned(),
            width: 20,
            height: 20,
        }))
        .expect("fill");
        loader.request(IconTarget::StartSlot(1), "old", 20, 20);
        loader.bump_generation();
        assert!(rx.try_recv().is_ok());
        let _ = loader.drain_ready();
        assert_eq!(loader.retry.len(), 0);
        assert_eq!(loader.pending.len(), 0);
    }

    #[test]
    fn generic_application_icon_is_not_brand_artwork() {
        assert_ne!(GENERIC_APP_ICON, "flamewm-icon");
        assert!(!is_brand_fallback(&Rgb8Raster {
            source: format!("packaged/assets/web/breeze/{GENERIC_APP_ICON}.svg").into(),
            width: 20,
            height: 20,
            pixels: vec![1; 20 * 20 * 4].into(),
            origin: flamewm_integrations_linux::icons::IconOrigin::PackagedBreeze,
            fallback_reason: None,
        }));
    }

    #[test]
    fn set_theme_is_noop_when_unchanged_and_sends_one_change_per_switch() {
        let (tx, rx) = sync_channel::<WorkerMsg>(4);
        let (_res_tx, res_rx) = sync_channel::<IconResult>(4);
        let mut loader = loader_with_channels(tx, res_rx);
        loader.theme = "ThemeA".to_owned();
        let generation = loader.generation();
        assert!(!loader.set_theme("ThemeA"));
        assert!(
            rx.try_recv().is_err(),
            "unchanged theme must not reach worker"
        );
        assert_eq!(loader.generation(), generation);

        loader.request(IconTarget::StartSlot(0), "old", 20, 20);
        assert!(loader.set_theme("ThemeB"));
        assert_eq!(loader.generation(), generation.wrapping_add(1).max(1));
        assert!(loader.pending.is_empty(), "in-flight keys are forgotten");
        let WorkerMsg::Icon(_) = rx.try_recv().expect("old request queued first") else {
            panic!("expected icon request first");
        };
        let WorkerMsg::Theme(name) = rx.try_recv().expect("theme change queued") else {
            panic!("expected theme message");
        };
        assert_eq!(name, "ThemeB");
        assert!(
            rx.try_recv().is_err(),
            "exactly one theme message per switch"
        );
    }

    #[test]
    fn theme_switch_rerequests_old_key_and_rejects_stale_reply() {
        let (tx, rx) = sync_channel::<WorkerMsg>(8);
        let (res_tx, res_rx) = sync_channel::<IconResult>(8);
        let mut loader = loader_with_channels(tx, res_rx);
        loader.theme = "ThemeA".to_owned();
        let old_generation = loader.generation();

        loader.request(IconTarget::TaskSlot(0), "app", 24, 24);
        assert!(loader.set_theme("ThemeB"));
        let new_generation = loader.generation();
        assert_ne!(old_generation, new_generation);

        // The key is forgotten by the theme switch, so it re-enqueues.
        loader.request(IconTarget::TaskSlot(0), "app", 24, 24);
        let mut icon_generations = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let WorkerMsg::Icon(req) = msg {
                icon_generations.push(req.generation);
            }
        }
        assert_eq!(icon_generations, vec![old_generation, new_generation]);

        // Old-generation reply for the same key is rejected; new one is accepted.
        res_tx
            .try_send(IconResult {
                target: IconTarget::TaskSlot(0),
                generation: old_generation,
                name: "app".to_owned(),
                width: 24,
                height: 24,
                raster: None,
            })
            .expect("queue stale");
        assert_eq!(loader.drain_ready().len(), 0);
        assert_eq!(loader.stale_drops, 1);

        res_tx
            .try_send(IconResult {
                target: IconTarget::TaskSlot(0),
                generation: new_generation,
                name: "app".to_owned(),
                width: 24,
                height: 24,
                raster: None,
            })
            .expect("queue fresh");
        let ready = loader.drain_ready();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].generation, new_generation);
        assert_eq!(loader.stale_drops, 1);
    }

    #[test]
    fn request_waits_behind_a_theme_change_that_had_no_queue_room() {
        let (tx, rx) = sync_channel::<WorkerMsg>(1);
        let (_res_tx, res_rx) = sync_channel::<IconResult>(4);
        let mut loader = loader_with_channels(tx.clone(), res_rx);
        loader.theme = "ThemeA".to_owned();
        tx.try_send(WorkerMsg::Theme("filler".to_owned()))
            .expect("fill queue");
        assert!(loader.set_theme("ThemeB"));
        assert_eq!(loader.theme_outbox.as_deref(), Some("ThemeB"));

        assert!(matches!(rx.try_recv(), Ok(WorkerMsg::Theme(name)) if name == "filler"));
        loader.request(IconTarget::StartSlot(0), "new", 20, 20);
        // The theme change goes first; the icon waits for room behind it instead of overtaking.
        assert!(matches!(rx.try_recv(), Ok(WorkerMsg::Theme(name)) if name == "ThemeB"));
        assert!(rx.try_recv().is_err(), "icon must not overtake the theme");
        assert_eq!(loader.retry.len(), 1);

        loader.drain_ready();
        assert!(matches!(rx.try_recv(), Ok(WorkerMsg::Icon(req)) if req.name == "new"));
    }
}
