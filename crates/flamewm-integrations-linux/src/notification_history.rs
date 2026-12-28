//! Bounded notification history with per-application grouping, Do Not Disturb, and per-app mute.
//!
//! Pure state: no D-Bus, no timers. The notification provider feeds accepted notifications in
//! through [`NotificationHistory::record`], which decides whether a transient popup may show.

use std::collections::{BTreeSet, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};

use crate::notifications::{NotificationUrgency, NotificationView};

/// Upper bound on distinct muted application names, so the mute set and its persisted lines stay
/// bounded alongside the history entries in the same file. Mutes beyond the cap in a legacy file
/// are dropped on decode (in file order) and the file is rewritten clean on the next save.
pub const MAX_MUTED_APPS: usize = 64;

/// One recorded notification. `seq` is a history-local key; freedesktop ids are reused and are
/// therefore not used to address history entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub seq: u64,
    pub received_at_ms: u64,
    pub view: NotificationView,
}

/// Entries from one application, newest first. The centre groups with `notification_center::view`;
/// this shape exists for the history tests only.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryGroup {
    pub app_name: String,
    /// Stable identity of the group's source; `None` for an unidentified source, which is never
    /// muted and never merged with an identified source of the same name.
    pub app_key: Option<String>,
    pub newest_seq: u64,
    pub entries: Vec<u64>,
    pub muted: bool,
}

/// Whether a freshly recorded notification may raise a transient popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupDecision {
    Show,
    Suppress(SuppressReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuppressReason {
    AppMuted,
    DoNotDisturb,
}

/// One change to the store, in the order it happened. A replica that applies these in order ends
/// equal to the store, so the writer thread can save without the reactor encoding anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryChange {
    Insert {
        seq: u64,
        received_at_ms: u64,
        view: NotificationView,
    },
    Replace {
        seq: u64,
        received_at_ms: u64,
        view: NotificationView,
    },
    Remove(u64),
    Clear,
    SetDnd(bool),
    SetMuted {
        app_name: String,
        muted: bool,
    },
}

#[derive(Debug, Clone)]
pub struct NotificationHistory {
    entries: VecDeque<HistoryEntry>,
    capacity: usize,
    next_seq: u64,
    dnd: bool,
    /// Automatic Do Not Disturb (fullscreen, application inhibition). In memory only: never
    /// persisted, journaled or counted as a change, so it cannot dirty the history file.
    auto_dnd: bool,
    muted_apps: BTreeSet<String>,
    revision: u64,
    /// Sum of [`entry_text_bytes`] over `entries`; kept in step by every mutation.
    text_bytes: usize,
    /// Bumped by mutations that cannot be expressed as appended entry lines.
    layout: u64,
    /// Highest `seq` known to be on disk; newer entries are appended, not re-encoded.
    saved_seq: u64,
    /// Highest `seq` ever evicted. An entry evicted before it was saved never reaches the file, but
    /// its size shaped the eviction of older entries; appending would let the file's replay keep
    /// those older entries, so the next save rewrites instead.
    evicted_seq: u64,
    /// Revision and layout last persisted by `save_file`.
    saved_revision: u64,
    saved_layout: u64,
    /// Set for a torn or legacy file so the next save rewrites a clean snapshot.
    needs_compaction: bool,
    /// Changes since the last [`Self::take_journal`]. `None` until [`Self::enable_journal`], so a
    /// store whose changes are not replayed elsewhere keeps no log.
    journal: Option<Vec<HistoryChange>>,
}

/// How long after the newest entry an identical notification still counts as a repeat to fold.
/// A later identical notification is a new event and is recorded.
pub const REPEAT_WINDOW_MS: u64 = 60_000;

/// Persisted-text budget for retained entries. Oldest entries are evicted to stay under it.
/// Counting the persisted (capped, escaped) bytes keeps eviction replay on decode faithful.
pub const MAX_HISTORY_TEXT_BYTES: usize = 256 * 1024;

/// Byte length of one field after the persistence cap and escaping, without allocating.
fn escaped_bytes(value: &str, cap: usize) -> usize {
    value
        .chars()
        .take(cap)
        .map(|ch| match ch {
            '\\' | '\t' | '\n' | '\r' => 2,
            other => other.len_utf8(),
        })
        .sum()
}

/// Persisted size of one entry. Actions and icon names are not persisted, so they do not count.
fn entry_text_bytes(view: &NotificationView) -> usize {
    escaped_bytes(&view.app_name, MAX_PERSISTED_TEXT_CHARS)
        + escaped_bytes(&view.summary, MAX_PERSISTED_TEXT_CHARS)
        + escaped_bytes(&view.body, MAX_PERSISTED_TEXT_CHARS)
}

/// The part of a view that history retains. History never renders images or icons: the center rows
/// show text, actions, progress and urgency only. The live toast keeps its own copy, so the decoded
/// RGBA payload (up to 1 MiB per entry) and the icon-theme name are dropped here instead of being
/// retained per entry. Text is cut to what persistence keeps, so the stored text and
/// [`entry_text_bytes`] agree: an unbounded raw field would be counted at the capped size but
/// retained in full. Idempotent, so a replayed change lands on the same view.
fn retained(mut view: NotificationView) -> NotificationView {
    view.image = None;
    view.icon_name = None;
    truncate_persisted(&mut view.app_name);
    truncate_persisted(&mut view.summary);
    truncate_persisted(&mut view.body);
    view
}

impl NotificationHistory {
    /// `capacity` is clamped to at least one entry.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            capacity: capacity.max(1),
            next_seq: 1,
            dnd: false,
            auto_dnd: false,
            muted_apps: BTreeSet::new(),
            revision: 0,
            text_bytes: 0,
            layout: 0,
            saved_seq: 0,
            evicted_seq: 0,
            saved_revision: 0,
            saved_layout: 0,
            needs_compaction: false,
            journal: None,
        }
    }

    /// Records a notification and returns whether it may show a popup.
    ///
    /// Every notification is stored. Popup rules: a muted application never pops up, not even
    /// for critical urgency. Under Do Not Disturb, the user's or the automatic one, only critical
    /// notifications pop up. The oldest entry is evicted once capacity is reached.
    pub fn record(&mut self, view: NotificationView, received_at_ms: u64) -> PopupDecision {
        let decision = self.popup_decision(view.app_key.as_deref(), view.urgency);
        self.push(view, received_at_ms);
        decision
    }

    /// The popup rule for a notification, without recording it. Only a stable identity can be
    /// muted; an unidentified source is governed by Do Not Disturb alone.
    #[must_use]
    pub fn popup_decision(
        &self,
        app_key: Option<&str>,
        urgency: NotificationUrgency,
    ) -> PopupDecision {
        if app_key.is_some_and(|key| self.muted_apps.contains(key)) {
            PopupDecision::Suppress(SuppressReason::AppMuted)
        } else if (self.dnd || self.auto_dnd) && urgency != NotificationUrgency::Critical {
            PopupDecision::Suppress(SuppressReason::DoNotDisturb)
        } else {
            PopupDecision::Show
        }
    }

    /// Whether `view` repeats the newest entry within [`REPEAT_WINDOW_MS`]: same application,
    /// text, urgency, progress, default action and actions. A repeat is not recorded again, so a
    /// looping sender cannot evict other applications' entries. Icons are not kept in history, so
    /// not compared. A clock that moved backwards is not a repeat, so it cannot suppress history.
    #[must_use]
    pub fn is_repeat_of_newest(&self, view: &NotificationView, received_at_ms: u64) -> bool {
        self.entries.back().is_some_and(|newest| {
            let stored = &newest.view;
            received_at_ms
                .checked_sub(newest.received_at_ms)
                .is_some_and(|age| age < REPEAT_WINDOW_MS)
                && stored.urgency == view.urgency
                && stored.progress == view.progress
                && stored.default_action == view.default_action
                && stored.actions == view.actions
                && same_stored_text(&stored.app_name, &view.app_name)
                && same_stored_text(&stored.summary, &view.summary)
                && same_stored_text(&stored.body, &view.body)
        })
    }

    fn push(&mut self, view: NotificationView, received_at_ms: u64) {
        let seq = self.next_seq;
        self.push_with_seq(view, received_at_ms, seq);
    }

    /// Used by decode and by a replica to apply an insert with its original key, instead of
    /// allocating a new one. Eviction is decided here, so a replay evicts exactly as the store did.
    fn push_with_seq(&mut self, view: NotificationView, received_at_ms: u64, seq: u64) {
        let view = retained(view);
        let bytes = entry_text_bytes(&view);
        while !self.entries.is_empty()
            && (self.entries.len() == self.capacity
                || self.text_bytes + bytes > MAX_HISTORY_TEXT_BYTES)
        {
            self.evict_oldest();
        }
        self.text_bytes += bytes;
        self.journal_with(|| HistoryChange::Insert {
            seq,
            received_at_ms,
            view: view.clone(),
        });
        self.entries.push_back(HistoryEntry {
            seq,
            received_at_ms,
            view,
        });
        self.next_seq = self.next_seq.max(seq.saturating_add(1));
        self.revision += 1;
    }

    fn evict_oldest(&mut self) {
        if let Some(evicted) = self.entries.pop_front() {
            self.text_bytes -= entry_text_bytes(&evicted.view);
            self.evicted_seq = self.evicted_seq.max(evicted.seq);
        }
    }

    fn journal_with(&mut self, change: impl FnOnce() -> HistoryChange) {
        if let Some(journal) = self.journal.as_mut() {
            journal.push(change());
        }
    }

    /// A copy without the journal, equal to this store. Clone it before [`Self::enable_journal`]
    /// to get a replica that starts from the same state as the store.
    #[must_use]
    pub fn replica(&self) -> Self {
        let mut copy = self.clone();
        copy.journal = None;
        copy
    }

    /// Starts recording changes for [`Self::take_journal`].
    pub fn enable_journal(&mut self) {
        if self.journal.is_none() {
            self.journal = Some(Vec::new());
        }
    }

    /// Changes since the last call, oldest first. Empty when journaling is off.
    pub fn take_journal(&mut self) -> Vec<HistoryChange> {
        self.journal
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Replays one change made on the store this store is a replica of. Each mutator applies the
    /// same rules as the store, so the replica's eviction and text budget match the store's.
    pub fn apply(&mut self, change: HistoryChange) {
        match change {
            HistoryChange::Insert {
                seq,
                received_at_ms,
                view,
            } => self.push_with_seq(view, received_at_ms, seq),
            HistoryChange::Replace {
                seq,
                received_at_ms,
                view,
            } => {
                self.replace(seq, view, received_at_ms);
            }
            HistoryChange::Remove(seq) => {
                self.remove(seq);
            }
            HistoryChange::Clear => self.clear(),
            HistoryChange::SetDnd(enabled) => self.set_dnd(enabled),
            HistoryChange::SetMuted { app_name, muted } => {
                self.set_app_muted(&app_name, muted);
            }
        }
    }

    /// Removes one entry by `seq`. Returns false when it was already evicted or removed.
    pub fn remove(&mut self, seq: u64) -> bool {
        let Some(index) = self.entries.iter().position(|entry| entry.seq == seq) else {
            return false;
        };
        if let Some(removed) = self.entries.remove(index) {
            self.text_bytes -= entry_text_bytes(&removed.view);
        }
        self.layout += 1;
        self.revision += 1;
        self.journal_with(|| HistoryChange::Remove(seq));
        true
    }

    /// Replaces the content and time of entry `seq` in one step, keeping its key. The entry takes
    /// the newest position, as a remove followed by a record would leave it, but it is never absent
    /// in between and is not counted twice. Returns false when the entry was already evicted,
    /// cleared or removed. The text budget is kept by evicting the oldest entries. The change is a
    /// layout change, so the file is rewritten and the replaced text does not survive in it.
    pub fn replace(&mut self, seq: u64, view: NotificationView, received_at_ms: u64) -> bool {
        let Some(index) = self.entries.iter().position(|entry| entry.seq == seq) else {
            return false;
        };
        let Some(mut entry) = self.entries.remove(index) else {
            return false;
        };
        self.text_bytes -= entry_text_bytes(&entry.view);
        entry.view = retained(view);
        entry.received_at_ms = received_at_ms;
        self.text_bytes += entry_text_bytes(&entry.view);
        self.journal_with(|| HistoryChange::Replace {
            seq,
            received_at_ms,
            view: entry.view.clone(),
        });
        self.entries.push_back(entry);
        while self.entries.len() > 1 && self.text_bytes > MAX_HISTORY_TEXT_BYTES {
            self.evict_oldest();
        }
        self.layout += 1;
        self.revision += 1;
        true
    }

    pub fn clear(&mut self) {
        if !self.entries.is_empty() {
            self.entries.clear();
            self.text_bytes = 0;
            self.layout += 1;
            self.revision += 1;
            self.journal_with(|| HistoryChange::Clear);
        }
    }

    /// Bytes of persisted text across all entries; never exceeds [`MAX_HISTORY_TEXT_BYTES`]
    /// except for one entry that alone is larger than the budget.
    #[must_use]
    pub const fn text_bytes(&self) -> usize {
        self.text_bytes
    }

    pub fn set_dnd(&mut self, enabled: bool) {
        if self.dnd != enabled {
            self.dnd = enabled;
            self.layout += 1;
            self.revision += 1;
            self.journal_with(|| HistoryChange::SetDnd(enabled));
        }
    }

    /// Monotonic counter bumped by every observable change; lets consumers skip re-projection.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub const fn dnd(&self) -> bool {
        self.dnd
    }

    /// Sets the automatic Do Not Disturb. It only changes which new popups show, so it does not
    /// bump the revision, touch the journal or schedule a save; the user's switch stays [`Self::dnd`].
    pub const fn set_auto_dnd(&mut self, active: bool) {
        self.auto_dnd = active;
    }

    #[must_use]
    pub const fn auto_dnd(&self) -> bool {
        self.auto_dnd
    }

    /// Returns false when the mute set is full or `app_name` exceeds the persisted-name cap and
    /// is not already muted.
    pub fn set_app_muted(&mut self, app_name: &str, muted: bool) -> bool {
        if !muted {
            if self.muted_apps.remove(app_name) {
                self.layout += 1;
                self.revision += 1;
                self.journal_with(|| HistoryChange::SetMuted {
                    app_name: app_name.to_owned(),
                    muted: false,
                });
            }
            return true;
        }
        if self.muted_apps.contains(app_name) {
            return true;
        }
        if self.muted_apps.len() >= MAX_MUTED_APPS
            || app_name.chars().count() > MAX_PERSISTED_MUTE_CHARS
        {
            return false;
        }
        self.muted_apps.insert(app_name.to_owned());
        self.layout += 1;
        self.revision += 1;
        self.journal_with(|| HistoryChange::SetMuted {
            app_name: app_name.to_owned(),
            muted: true,
        });
        true
    }

    #[must_use]
    pub fn is_app_muted(&self, app_name: &str) -> bool {
        self.muted_apps.contains(app_name)
    }

    /// Entries newest first.
    pub fn entries(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.entries.iter().rev()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Groups by stable source identity, or by display name for an unidentified source. Groups are
    /// ordered by their newest entry, newest first.
    #[cfg(test)]
    #[must_use]
    pub fn groups(&self) -> Vec<HistoryGroup> {
        let mut groups: Vec<HistoryGroup> = Vec::new();
        // One pass: the key is (identified, identity-or-name), so an unidentified source can never
        // share a group with an identified one that happens to have the same display name.
        let mut positions: std::collections::HashMap<(bool, &str), usize> =
            std::collections::HashMap::new();
        for entry in self.entries.iter().rev() {
            let key = entry.view.app_key.as_deref();
            let identity = (key.is_some(), key.unwrap_or(entry.view.app_name.as_str()));
            if let Some(position) = positions.get(&identity).copied() {
                if let Some(group) = groups.get_mut(position) {
                    group.entries.push(entry.seq);
                }
            } else {
                positions.insert(identity, groups.len());
                groups.push(HistoryGroup {
                    app_name: entry.view.app_name.clone(),
                    app_key: entry.view.app_key.clone(),
                    newest_seq: entry.seq,
                    entries: vec![entry.seq],
                    muted: key.is_some_and(|key| self.muted_apps.contains(key)),
                });
            }
        }
        groups
    }

    /// Muted source identities, sorted.
    pub fn muted_apps(&self) -> impl Iterator<Item = &str> {
        self.muted_apps.iter().map(String::as_str)
    }
}

/// Largest history file read at startup; anything bigger is treated as corrupt and ignored.
pub const MAX_HISTORY_FILE_BYTES: u64 = 512 * 1024;
const HISTORY_HEADER: &str = "flamewm-notification-history 1";
/// Per-field character cap applied when persisting and when retaining entry text, bounding each
/// record line and keeping `text_bytes` exact.
const MAX_PERSISTED_TEXT_CHARS: usize = 2048;
/// Mute names are capped shorter so the whole mute set fits beside the entries in one file.
const MAX_PERSISTED_MUTE_CHARS: usize = 255;
/// Rewrite the snapshot once appended entry lines reach three quarters of the file cap.
const HISTORY_COMPACT_BYTES: u64 = MAX_HISTORY_FILE_BYTES * 3 / 4;

fn open_history(path: &Path, access: OFlags) -> Option<File> {
    let fd = rustix::fs::open(
        path,
        access | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let file = File::from(fd);
    let metadata = file.metadata().ok()?;
    (metadata.is_file() && metadata.uid() == rustix::process::geteuid().as_raw()).then_some(file)
}

impl NotificationHistory {
    /// Serializes entries (oldest first), DND, and mutes as line-oriented, tab-separated text.
    #[must_use]
    pub fn encode(&self) -> String {
        let mut out = String::new();
        out.push_str(HISTORY_HEADER);
        out.push('\n');
        out.push_str(if self.dnd { "dnd\t1\n" } else { "dnd\t0\n" });
        for app in &self.muted_apps {
            out.push_str("mute\t");
            push_escaped(&mut out, app, MAX_PERSISTED_MUTE_CHARS);
            out.push('\n');
        }
        for entry in &self.entries {
            push_entry_line(&mut out, entry);
        }
        out
    }

    /// Parses [`Self::encode`] output. Entry lines carry their original `seq` so replay retains
    /// the same newest entries; legacy six-field lines are still accepted with fresh seqs.
    /// Unknown or malformed lines are skipped. The newest `capacity` entries and at most
    /// [`MAX_MUTED_APPS`] mutes survive; dropped lines flag `needs_compaction` for a clean rewrite.
    #[must_use]
    pub fn decode(text: &str, capacity: usize) -> Self {
        let mut history = Self::new(capacity);
        let mut lines = text.lines();
        if lines.next() != Some(HISTORY_HEADER) {
            return history;
        }
        let decoded_view =
            |app: &str, summary: &str, body: &str, urgency, key: &str| NotificationView {
                id: 0,
                app_name: unescape(app),
                // A stored identity is re-validated: a damaged or hand-edited key is dropped, not muted.
                app_key: (!key.is_empty())
                    .then(|| crate::notifications::valid_app_key(&unescape(key)))
                    .flatten(),
                summary: unescape(summary),
                body: unescape(body),
                urgency,
                progress: None,
                actions: Vec::new(),
                default_action: false,
                image: None,
                icon_name: None,
            };
        let mut dropped = false;
        let mut entry_lines = 0;
        for line in lines {
            // Stack buffer instead of a heap `Vec` for every line of a file that can hold
            // thousands of them. `splitn(8, ..)` yields at most eight fields.
            let mut fields = [""; 8];
            let mut count = 0;
            for field in line.splitn(8, '\t') {
                if let Some(slot) = fields.get_mut(count) {
                    *slot = field;
                    count += 1;
                }
            }
            match &fields[..count] {
                ["dnd", value] => history.dnd = *value == "1",
                ["mute", app] => {
                    let app_name = unescape(app);
                    if app_name.chars().count() > MAX_PERSISTED_MUTE_CHARS
                        || !history.set_app_muted(&app_name, true)
                    {
                        dropped = true;
                    }
                }
                // Current lines carry the stable identity as an optional eighth field (empty when
                // unidentified); seven-field lines from earlier builds have no identity.
                [
                    "entry",
                    seq,
                    received,
                    urgency,
                    app,
                    summary,
                    body,
                    key @ ..,
                ] if key.len() <= 1 => {
                    let (Ok(seq), Ok(received_at_ms), Some(urgency)) = (
                        seq.parse::<u64>(),
                        received.parse::<u64>(),
                        parse_urgency(urgency),
                    ) else {
                        dropped = true;
                        continue;
                    };
                    if seq == 0 {
                        dropped = true;
                        continue;
                    }
                    let key = key.first().copied().unwrap_or("");
                    history.push_with_seq(
                        decoded_view(app, summary, body, urgency, key),
                        received_at_ms,
                        seq,
                    );
                    entry_lines += 1;
                }
                // Legacy six-field lines have no key; replay assigns a fresh one.
                ["entry", received, urgency, app, summary, body] => {
                    let (Ok(received_at_ms), Some(urgency)) =
                        (received.parse::<u64>(), parse_urgency(urgency))
                    else {
                        dropped = true;
                        continue;
                    };
                    history.push(
                        decoded_view(app, summary, body, urgency, ""),
                        received_at_ms,
                    );
                    entry_lines += 1;
                }
                _ => dropped = true,
            }
        }
        // Entries evicted while replaying a legacy oversized file also leave stale lines.
        dropped |= history.entries.len() < entry_lines;
        history.needs_compaction = dropped;
        history.revision = 0;
        history.saved_revision = 0;
        history.saved_layout = history.layout;
        history.saved_seq = history.next_seq.saturating_sub(1);
        history
    }

    /// Loads from `path`. A missing, oversized, or unreadable file yields an empty history.
    #[must_use]
    pub fn load_file(path: &std::path::Path, capacity: usize) -> Self {
        if let Some(file) = open_history(path, OFlags::RDONLY) {
            let mut bytes = Vec::new();
            if file
                .take(MAX_HISTORY_FILE_BYTES + 1)
                .read_to_end(&mut bytes)
                .is_ok()
                && bytes.len() as u64 <= MAX_HISTORY_FILE_BYTES
            {
                // Invalid UTF-8 damages only the bytes it touches: lossy decoding keeps every
                // intact line, instead of discarding the whole file and rewriting it empty later.
                let text = String::from_utf8_lossy(&bytes);
                let text: &str = &text;
                let complete = text.ends_with('\n');
                let valid = if complete {
                    text
                } else {
                    text.rsplit_once('\n').map_or("", |(prefix, _)| prefix)
                };
                let mut history = Self::decode(valid, capacity);
                history.needs_compaction |= !complete
                    || valid.lines().next() != Some(HISTORY_HEADER)
                    || std::str::from_utf8(&bytes).is_err();
                return history;
            }
        }
        let mut history = Self::new(capacity);
        history.needs_compaction = true;
        history
    }

    /// Persists changes since the last save. Entry-only changes append one line per new entry;
    /// other changes rewrite the snapshot atomically. A rewrite also happens for a missing,
    /// torn, or nearly full file, so repeated appends stay bounded and the file stays loadable.
    pub fn save_file(&mut self, path: &std::path::Path) -> std::io::Result<()> {
        if self.revision == self.saved_revision {
            return Ok(());
        }
        if !self.needs_compaction
            && self.layout == self.saved_layout
            && self.evicted_seq <= self.saved_seq
            && let Some(mut file) = open_history(path, OFlags::WRONLY | OFlags::APPEND)
        {
            let metadata = file.metadata()?;
            if metadata.mode() & 0o777 == 0o600
                && metadata.nlink() == 1
                && (1..=HISTORY_COMPACT_BYTES).contains(&metadata.len())
            {
                let append = self.pending_entry_lines();
                if !append.is_empty()
                    && metadata.len() + append.len() as u64 <= MAX_HISTORY_FILE_BYTES
                {
                    if let Err(error) = file
                        .write_all(append.as_bytes())
                        .and_then(|()| file.sync_data())
                    {
                        self.needs_compaction = true;
                        return Err(error);
                    }
                    self.saved_seq = self.next_seq.saturating_sub(1);
                    self.saved_revision = self.revision;
                    return Ok(());
                }
            }
        }
        self.save_snapshot(path)
    }

    /// New entry lines, oldest first. Appended lines are understood by [`Self::decode`], and
    /// eviction is replayed there through the same capacity and text caps as live history.
    fn pending_entry_lines(&self) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            if entry.seq > self.saved_seq {
                push_entry_line(&mut out, entry);
            }
        }
        out
    }

    fn save_snapshot(&mut self, path: &std::path::Path) -> std::io::Result<()> {
        let encoded = self.snapshot_for_save()?;
        write_snapshot_file(path, &encoded)?;
        self.mark_saved();
        Ok(())
    }

    /// Full snapshot text. Fails past the file cap, so an oversized file is never written.
    pub fn snapshot_for_save(&self) -> std::io::Result<String> {
        let encoded = self.encode();
        if encoded.len() as u64 > MAX_HISTORY_FILE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "notification history exceeds file cap",
            ));
        }
        Ok(encoded)
    }

    /// Records that the current revision and layout are on disk, so later saves are relative to it.
    pub fn mark_saved(&mut self) {
        self.saved_seq = self.next_seq.saturating_sub(1);
        self.saved_layout = self.layout;
        self.saved_revision = self.revision;
        self.needs_compaction = false;
    }
}

/// Writes a full snapshot atomically. Creates the parent directory first.
pub fn write_snapshot_file(path: &Path, encoded: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Owner-only (0600) temporary file, fsynced, then renamed over the target: the target never
    // becomes visible with unwritten bytes, and the history text is not readable by other users.
    // A symlink at the history path is replaced, never written through: private state must not
    // land in a file somewhere else.
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        std::fs::remove_file(path)?;
    }
    write_private_replace(path, encoded)
}

/// Writes `text` to a new owner-only sibling file, fsyncs it, and renames it over `path`. The
/// history is always private, so no existing mode is kept, and nothing is read back to compare: a
/// caller only gets here after a change, and the rename is the single step that changes `path`, so
/// a crash leaves either the old snapshot or the new one. The directory fsync is best effort.
fn write_private_replace(path: &Path, text: &str) -> std::io::Result<()> {
    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);
    let Some(file_name) = path.file_name() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "history path must name a file",
        ));
    };
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    for _ in 0..16 {
        let mut temp_name = file_name.to_os_string();
        temp_name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let temp = parent.join(temp_name);
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let written = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = written.and_then(|()| std::fs::rename(&temp, path)) {
            let _ = std::fs::remove_file(&temp);
            return Err(error);
        }
        if let Ok(directory) = File::open(parent) {
            let _ = directory.sync_all();
        }
        return Ok(());
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not reserve a unique history temporary file",
    ))
}

/// Most changes queued for the writer thread before the queue collapses into one snapshot. Each
/// queued insert holds one retained view (text capped per field), so this bounds what a stalled
/// disk can pin in memory.
const MAX_QUEUED_CHANGES: usize = 256;

/// What the writer takes in one wake-up: a snapshot to adopt, the changes that follow it, and
/// whether the writer is closing.
type Taken = (Option<Box<NotificationHistory>>, Vec<HistoryChange>, bool);

/// Changes the reactor handed over and the writer has not taken, oldest first. Past
/// [`MAX_QUEUED_CHANGES`] the queue collapses into one copy of the store. The store already
/// reflects every queued change, so the copy replaces them all, removals and clears included, and
/// nothing is lost. Changes handed over after a copy are applied on top of it.
#[derive(Default)]
struct Backlog {
    snapshot: Option<Box<NotificationHistory>>,
    changes: Vec<HistoryChange>,
    closed: bool,
}

impl Backlog {
    /// Takes the store's journal and queues it, or collapses the queue when it would pass the
    /// bound. Returns whether the store had any changes. Copying the store is the only cost, and it
    /// runs only past the bound, so it never waits on the disk.
    fn hand_over(&mut self, store: &mut NotificationHistory) -> bool {
        let changes = store.take_journal();
        if changes.is_empty() {
            return false;
        }
        if self.changes.len() + changes.len() <= MAX_QUEUED_CHANGES {
            self.changes.extend(changes);
        } else {
            self.snapshot = Some(Box::new(store.replica()));
            self.changes.clear();
        }
        true
    }

    fn take(&mut self) -> Taken {
        (
            self.snapshot.take(),
            std::mem::take(&mut self.changes),
            self.closed,
        )
    }
}

/// The backlog and the signal that wakes the writer.
#[derive(Default)]
struct Shared {
    backlog: Mutex<Backlog>,
    ready: Condvar,
}

impl Shared {
    /// Blocks until there is something to save or the writer is closing. While a failed save is
    /// backing off, only closing or the retry time wakes it: changes that arrive meanwhile queue
    /// (and collapse past the bound) and go out with the retry, so a stalled disk is not hammered.
    fn wait_for_work(&self, retry_at: Option<Instant>) -> Taken {
        let mut backlog = self.backlog.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let ready = match retry_at {
                Some(at) => backlog.closed || Instant::now() >= at,
                None => backlog.closed || backlog.snapshot.is_some() || !backlog.changes.is_empty(),
            };
            if ready {
                break;
            }
            backlog = match retry_at {
                None => self
                    .ready
                    .wait(backlog)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(at) => {
                    let timeout = at.saturating_duration_since(Instant::now());
                    self.ready
                        .wait_timeout(backlog, timeout)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
        backlog.take()
    }
}

/// Owns the one thread that writes history files. The reactor hands its journal over with
/// [`HistoryWriter::submit`] and never waits for the disk. The thread replays what it takes, in
/// order, on a replica of the store and saves that replica with
/// [`NotificationHistory::save_file`]: entry-only changes are appended in place, anything else
/// rewrites the file atomically. While the disk stalls, the queue is bounded by
/// `MAX_QUEUED_CHANGES`: past it, the queue becomes one copy of the store, so the next save writes
/// the current state and no change is lost.
pub struct HistoryWriter {
    shared: Arc<Shared>,
    done: mpsc::Receiver<()>,
    handle: Option<JoinHandle<()>>,
}

impl HistoryWriter {
    /// Starts the writer thread with `replica`, a copy of the store as it is on disk. A failed save
    /// is retried after `retry`; changes that arrive in the meantime are applied before the retry.
    pub fn spawn(
        path: PathBuf,
        replica: NotificationHistory,
        retry: Duration,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let (done_tx, done_rx) = mpsc::channel();
        let writer_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("flamewm-history-writer".to_owned())
            .spawn(move || {
                let mut replica = replica;
                run_writer(&writer_shared, &mut replica, &path, retry);
                let _ = done_tx.send(());
            })?;
        Ok(Self {
            shared,
            done: done_rx,
            handle: Some(handle),
        })
    }

    /// Takes the store's journal and queues it, oldest first, for the writer. Never waits on the
    /// disk and never grows past the bound.
    pub fn submit(&self, store: &mut NotificationHistory) {
        let queued = {
            let mut backlog = self
                .shared
                .backlog
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            backlog.hand_over(store)
        };
        if !queued {
            return;
        }
        if self.handle.as_ref().is_some_and(JoinHandle::is_finished) {
            eprintln!(
                "flamewm-notifications: history writer stopped; recent changes are not saved"
            );
        } else {
            self.shared.ready.notify_one();
        }
    }

    /// Lets the writer apply and save what is queued, then joins it. Waits at most `timeout`; past
    /// that the thread is detached and the report says the latest changes may be unsaved.
    pub fn finish(mut self, timeout: Duration) {
        self.close();
        match self.done.recv_timeout(timeout) {
            Err(mpsc::RecvTimeoutError::Timeout) => eprintln!(
                "flamewm-notifications: history writer did not finish within {timeout:?}; the latest changes may be unsaved"
            ),
            _ => {
                if let Some(handle) = self.handle.take() {
                    let _ = handle.join();
                }
            }
        }
    }

    /// Marks the writer closed. It saves what is queued, makes one final attempt, then exits.
    fn close(&self) {
        let mut backlog = self
            .shared
            .backlog
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        backlog.closed = true;
        drop(backlog);
        self.shared.ready.notify_one();
    }
}

impl Drop for HistoryWriter {
    fn drop(&mut self) {
        self.close();
    }
}

fn run_writer(shared: &Shared, replica: &mut NotificationHistory, path: &Path, retry: Duration) {
    let mut retry_at: Option<Instant> = None;
    loop {
        let (snapshot, changes, closed) = shared.wait_for_work(retry_at);
        replay(replica, snapshot, changes);
        match replica.save_file(path) {
            Ok(()) => retry_at = None,
            Err(error) => {
                eprintln!("flamewm-notifications: saving notification history failed: {error}");
                retry_at = Some(Instant::now() + retry);
            }
        }
        if closed {
            // A close after a failed save gets one final attempt above, then the writer exits.
            break;
        }
    }
}

/// Brings `replica` to the store's state after a taken backlog. A snapshot replaces the replica but
/// keeps what the replica knows about the file, so the next save is decided against the bytes on
/// disk: the same append-or-rewrite choice as if every queued change had been replayed.
fn replay(
    replica: &mut NotificationHistory,
    snapshot: Option<Box<NotificationHistory>>,
    changes: Vec<HistoryChange>,
) {
    if let Some(store) = snapshot {
        let mut store = *store;
        store.saved_revision = replica.saved_revision;
        store.saved_layout = replica.saved_layout;
        store.saved_seq = replica.saved_seq;
        store.needs_compaction = replica.needs_compaction;
        *replica = store;
    }
    for change in changes {
        replica.apply(change);
    }
}

fn push_entry_line(out: &mut String, entry: &HistoryEntry) {
    use std::fmt::Write as _;
    out.push_str("entry\t");
    // Writing into `out` directly avoids a temporary `String` per number.
    let _ = write!(out, "{}\t{}\t", entry.seq, entry.received_at_ms);
    out.push_str(urgency_code(entry.view.urgency));
    for field in [&entry.view.app_name, &entry.view.summary, &entry.view.body] {
        out.push('\t');
        push_escaped(out, field, MAX_PERSISTED_TEXT_CHARS);
    }
    out.push('\t');
    if let Some(key) = &entry.view.app_key {
        push_escaped(out, key, MAX_PERSISTED_MUTE_CHARS);
    }
    out.push('\n');
}

fn urgency_code(urgency: NotificationUrgency) -> &'static str {
    match urgency {
        NotificationUrgency::Low => "l",
        NotificationUrgency::Normal => "n",
        NotificationUrgency::Critical => "c",
    }
}

fn parse_urgency(code: &str) -> Option<NotificationUrgency> {
    match code {
        "l" => Some(NotificationUrgency::Low),
        "n" => Some(NotificationUrgency::Normal),
        "c" => Some(NotificationUrgency::Critical),
        _ => None,
    }
}

/// Truncates `value` in place to at most `MAX_PERSISTED_TEXT_CHARS` characters, on a character
/// boundary. This is the same prefix [`push_escaped`] persists, so the retained field and the counted
/// persisted bytes match exactly (escaping is applied to the same characters either way).
fn truncate_persisted(value: &mut String) {
    let end = persisted_end(value);
    value.truncate(end);
}

/// Byte length of the persisted prefix of `value`, on a character boundary.
fn persisted_end(value: &str) -> usize {
    value
        .char_indices()
        .nth(MAX_PERSISTED_TEXT_CHARS)
        .map_or(value.len(), |(end, _)| end)
}

/// Compares a stored field with an incoming one, applying the same cap as [`truncate_persisted`].
fn same_stored_text(stored: &str, incoming: &str) -> bool {
    stored == &incoming[..persisted_end(incoming)]
}

/// Appends `value` escaped and capped into `out`, without an intermediate `String`.
fn push_escaped(out: &mut String, value: &str, cap: usize) {
    for ch in value.chars().take(cap) {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn test_dir(name: &str) -> std::path::PathBuf {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "flamewm-history-{name}-{}-{seq}",
            std::process::id()
        ))
    }

    fn view(app: &str, summary: &str, urgency: NotificationUrgency) -> NotificationView {
        NotificationView {
            id: 0,
            app_name: app.to_owned(),
            // One identity per test source, so the name-based fixtures keep their meaning.
            app_key: Some(app.to_owned()),
            summary: summary.to_owned(),
            body: String::new(),
            urgency,
            progress: None,
            actions: Vec::new(),
            default_action: false,
            image: None,
            icon_name: None,
        }
    }

    fn spawn_writer(path: &Path, replica: NotificationHistory) -> HistoryWriter {
        HistoryWriter::spawn(path.to_path_buf(), replica, Duration::from_millis(10))
            .expect("spawn writer")
    }

    /// Replays the store's journal on its replica and checks the two encode the same bytes.
    fn assert_replays(history: &mut NotificationHistory, replica: &mut NotificationHistory) {
        for change in history.take_journal() {
            replica.apply(change);
        }
        assert_eq!(replica.encode(), history.encode());
    }

    #[test]
    fn journal_replay_reproduces_every_mutation() {
        let mut history = NotificationHistory::new(3);
        let mut replica = history.replica();
        assert!(
            history.take_journal().is_empty(),
            "no journal until enabled"
        );
        history.enable_journal();

        history.record(view("mail", "a", NotificationUrgency::Normal), 1);
        history.record(view("chat", "b", NotificationUrgency::Normal), 2);
        assert_replays(&mut history, &mut replica);

        let newest = history.entries().next().unwrap().seq;
        assert!(history.replace(newest, view("chat", "b2", NotificationUrgency::Critical), 5));
        assert_replays(&mut history, &mut replica);

        history.record(view("mail", "c", NotificationUrgency::Normal), 3);
        history.record(view("mail", "d", NotificationUrgency::Normal), 4);
        assert_eq!(history.len(), 3, "capacity eviction is replayed too");
        assert_replays(&mut history, &mut replica);

        history.set_app_muted("mail", true);
        history.set_dnd(true);
        assert_replays(&mut history, &mut replica);

        let oldest = history.entries().last().unwrap().seq;
        assert!(history.remove(oldest));
        assert_replays(&mut history, &mut replica);

        history.clear();
        assert_replays(&mut history, &mut replica);
        assert_eq!(replica.len(), 0);
    }

    /// Takes the backlog as the writer does and replays it on `replica`.
    fn drain(backlog: &mut Backlog, replica: &mut NotificationHistory) {
        let (snapshot, changes, _) = backlog.take();
        replay(replica, snapshot, changes);
    }

    #[test]
    fn backlog_under_the_bound_keeps_every_change_in_order() {
        let mut store = NotificationHistory::new(4);
        store.enable_journal();
        let mut replica = store.replica();
        let mut backlog = Backlog::default();

        store.record(view("mail", "a", NotificationUrgency::Normal), 1);
        store.record(view("chat", "b", NotificationUrgency::Normal), 2);
        store.set_app_muted("mail", true);
        store.set_dnd(true);
        let newest = store.entries().next().unwrap().seq;
        assert!(store.replace(newest, view("chat", "b2", NotificationUrgency::Critical), 5));
        assert!(backlog.hand_over(&mut store));
        assert!(backlog.snapshot.is_none(), "no collapse under the bound");
        assert_eq!(backlog.changes.len(), 5);

        drain(&mut backlog, &mut replica);
        assert_eq!(replica.encode(), store.encode());
        assert!(
            !backlog.hand_over(&mut store),
            "an empty journal queues nothing"
        );
    }

    #[test]
    fn stalled_backlog_collapses_and_replays_removals_and_clears_exactly() {
        let mut store = NotificationHistory::new(8);
        store.enable_journal();
        let mut replica = store.replica();
        let mut backlog = Backlog::default();

        // The writer is stalled: batches keep arriving and none is taken.
        for index in 0..(MAX_QUEUED_CHANGES as u64 + 100) {
            store.record(
                view("mail", &format!("m{index}"), NotificationUrgency::Normal),
                index,
            );
            if index % 10 == 9 {
                backlog.hand_over(&mut store);
            }
            assert!(backlog.changes.len() <= MAX_QUEUED_CHANGES);
        }
        assert!(backlog.snapshot.is_some(), "the backlog collapsed");

        let oldest = store.entries().last().unwrap().seq;
        assert!(store.remove(oldest));
        backlog.hand_over(&mut store);
        store.clear();
        store.record(
            view("chat", "after-clear", NotificationUrgency::Normal),
            1_000,
        );
        backlog.hand_over(&mut store);

        drain(&mut backlog, &mut replica);
        assert_eq!(replica.encode(), store.encode());
        assert_eq!(replica.len(), 1, "the clear reaches the replica");
        assert!(backlog.snapshot.is_none() && backlog.changes.is_empty());
    }

    #[test]
    fn muted_source_entries_are_still_queued_and_replayed() {
        let mut store = NotificationHistory::new(4);
        store.enable_journal();
        let mut replica = store.replica();
        let mut backlog = Backlog::default();

        store.set_app_muted("spam", true);
        store.record(view("spam", "buy now", NotificationUrgency::Critical), 1);
        backlog.hand_over(&mut store);
        drain(&mut backlog, &mut replica);

        assert_eq!(replica.len(), 1, "a muted source keeps its history");
        assert!(replica.is_app_muted("spam"));
        assert_eq!(replica.encode(), store.encode());
    }

    #[test]
    fn replace_keeps_key_moves_to_newest_and_drops_old_text() {
        let dir = test_dir("replace");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(8);
        history.record(view("app", "old-secret", NotificationUrgency::Normal), 1);
        history.record(view("app", "other", NotificationUrgency::Normal), 2);
        history.save_file(&path).expect("save");

        assert!(history.replace(1, view("app", "new", NotificationUrgency::Critical), 3));
        assert!(!history.replace(9, view("app", "ghost", NotificationUrgency::Normal), 4));
        assert_eq!(history.len(), 2, "replace never adds or drops a row");
        let newest = history.entries().next().unwrap();
        assert_eq!((newest.seq, newest.view.summary.as_str()), (1, "new"));
        assert_eq!(newest.received_at_ms, 3);

        history.save_file(&path).expect("save replacement");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(
            !text.contains("old-secret"),
            "replaced text leaves the file"
        );
        let loaded = NotificationHistory::load_file(&path, 8);
        let summaries: Vec<&str> = loaded
            .entries()
            .map(|entry| entry.view.summary.as_str())
            .collect();
        assert_eq!(summaries, ["new", "other"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_keeps_the_text_budget() {
        let mut history = NotificationHistory::new(1000);
        for index in 0..200u64 {
            history.record(
                view("app", &"x".repeat(2000), NotificationUrgency::Normal),
                index,
            );
        }
        let before = history.len();
        let newest = history.entries().next().unwrap().seq;
        let summary = "y".repeat(MAX_PERSISTED_TEXT_CHARS);
        let grown = NotificationView {
            body: "z".repeat(MAX_PERSISTED_TEXT_CHARS),
            ..view("app", &summary, NotificationUrgency::Normal)
        };
        assert!(history.replace(newest, grown, 999));
        assert!(history.text_bytes() <= MAX_HISTORY_TEXT_BYTES);
        assert!(history.len() < before, "the oldest entries make room");
        assert_eq!(
            history.entries().next().unwrap().view.summary.len(),
            MAX_PERSISTED_TEXT_CHARS
        );
    }

    #[cfg(unix)]
    #[test]
    fn writer_applies_inserts_by_appending_in_place() {
        use std::os::unix::fs::MetadataExt;

        let dir = test_dir("writer-append");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(8);
        history.record(view("app", "first", NotificationUrgency::Normal), 1);
        history.save_file(&path).expect("baseline save");
        let inode = std::fs::metadata(&path).expect("metadata").ino();

        history.enable_journal();
        let writer = spawn_writer(&path, history.replica());
        history.record(view("app", "second", NotificationUrgency::Normal), 2);
        history.record(view("app", "third", NotificationUrgency::Normal), 3);
        writer.submit(&mut history);
        writer.finish(Duration::from_secs(5));

        assert_eq!(
            std::fs::metadata(&path).expect("metadata").ino(),
            inode,
            "entry-only changes append to the existing file"
        );
        let loaded = NotificationHistory::load_file(&path, 8);
        assert_eq!(loaded.encode(), history.encode());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn writer_rewrites_so_removed_and_cleared_text_leaves_the_file() {
        let dir = test_dir("writer-remove");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(8);
        history.record(view("app", "gone-secret", NotificationUrgency::Normal), 1);
        history.record(view("app", "kept", NotificationUrgency::Normal), 2);
        history.save_file(&path).expect("baseline save");

        history.enable_journal();
        let writer = spawn_writer(&path, history.replica());
        history.record(view("app", "later", NotificationUrgency::Normal), 3);
        let oldest = history.entries().last().unwrap().seq;
        assert!(history.remove(oldest));
        writer.submit(&mut history);
        writer.finish(Duration::from_secs(5));

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(
            !text.contains("gone-secret"),
            "removed text must leave the file"
        );
        assert_eq!(
            NotificationHistory::load_file(&path, 8).encode(),
            history.encode()
        );

        let cleared_path = dir.join("cleared.tsv");
        let mut cleared = NotificationHistory::new(8);
        cleared.record(view("app", "wiped-secret", NotificationUrgency::Normal), 1);
        cleared.save_file(&cleared_path).expect("save");
        cleared.enable_journal();
        let writer = spawn_writer(&cleared_path, cleared.replica());
        cleared.clear();
        writer.submit(&mut cleared);
        writer.finish(Duration::from_secs(5));
        let text = std::fs::read_to_string(&cleared_path).expect("read");
        assert!(
            !text.contains("wiped-secret"),
            "cleared text must leave the file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entry_evicted_before_its_save_does_not_resurrect_older_entries() {
        let dir = test_dir("evicted-unsaved");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(1000);
        history.record(view("a", "", NotificationUrgency::Normal), 1);
        history.save_file(&path).expect("baseline save");

        // Each big entry persists 4097 bytes. The 64th pushes the baseline and the first big entry
        // out of the byte budget. Neither reaches the file, so an append would make the file's replay
        // keep the baseline entry alive.
        let big = NotificationView {
            summary: "x".repeat(MAX_PERSISTED_TEXT_CHARS),
            body: "y".repeat(MAX_PERSISTED_TEXT_CHARS),
            ..view("a", "", NotificationUrgency::Normal)
        };
        for index in 0..64 {
            history.record(big.clone(), 2 + index);
        }
        assert!(
            history.entries().all(|entry| entry.seq != 1),
            "baseline entry is evicted"
        );
        history.save_file(&path).expect("save after eviction");
        assert_eq!(
            NotificationHistory::load_file(&path, 1000).encode(),
            history.encode()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_is_bounded_and_evicts_oldest() {
        let mut history = NotificationHistory::new(3);
        for index in 0..5 {
            history.record(
                view("mail", &format!("m{index}"), NotificationUrgency::Normal),
                index,
            );
        }
        assert_eq!(history.len(), 3);
        let summaries: Vec<&str> = history
            .entries()
            .map(|entry| entry.view.summary.as_str())
            .collect();
        assert_eq!(summaries, ["m4", "m3", "m2"]);
    }

    #[test]
    fn repeat_of_newest_is_folded_only_inside_the_window() {
        let mut history = NotificationHistory::new(10);
        history.record(view("chat", "again", NotificationUrgency::Normal), 1_000);
        let same = view("chat", "again", NotificationUrgency::Normal);
        assert!(history.is_repeat_of_newest(&same, 1_000 + REPEAT_WINDOW_MS - 1));
        assert!(!history.is_repeat_of_newest(&same, 1_000 + REPEAT_WINDOW_MS));
        assert!(
            !history.is_repeat_of_newest(&same, 999),
            "a clock that moved backwards is not a repeat"
        );
        let other_text = view("chat", "other", NotificationUrgency::Normal);
        assert!(!history.is_repeat_of_newest(&other_text, 1_001));
        let other_urgency = view("chat", "again", NotificationUrgency::Critical);
        assert!(!history.is_repeat_of_newest(&other_urgency, 1_001));
        history.record(view("mail", "x", NotificationUrgency::Normal), 1_002);
        assert!(
            !history.is_repeat_of_newest(&same, 1_003),
            "only the newest entry folds"
        );
    }

    #[test]
    fn capacity_zero_is_clamped_to_one() {
        let mut history = NotificationHistory::new(0);
        history.record(view("a", "1", NotificationUrgency::Normal), 0);
        history.record(view("a", "2", NotificationUrgency::Normal), 1);
        assert_eq!(history.len(), 1);
        assert_eq!(history.entries().next().unwrap().view.summary, "2");
    }

    #[test]
    fn groups_by_app_newest_first_with_counts() {
        let mut history = NotificationHistory::new(10);
        history.record(view("chat", "c1", NotificationUrgency::Normal), 0); // seq 1
        history.record(view("mail", "m1", NotificationUrgency::Normal), 1); // seq 2
        history.record(view("chat", "c2", NotificationUrgency::Normal), 2); // seq 3

        let groups = history.groups();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].app_name, "chat");
        assert_eq!(groups[0].newest_seq, 3);
        assert_eq!(groups[0].entries, vec![3, 1]);
        assert_eq!(groups[1].app_name, "mail");
        assert_eq!(groups[1].entries, vec![2]);
        assert!(!groups[0].muted);
    }

    #[test]
    fn dnd_suppresses_all_but_critical_popups_but_keeps_history() {
        let mut history = NotificationHistory::new(10);
        history.set_dnd(true);
        assert!(history.dnd());

        assert_eq!(
            history.record(view("a", "low", NotificationUrgency::Low), 0),
            PopupDecision::Suppress(SuppressReason::DoNotDisturb)
        );
        assert_eq!(
            history.record(view("a", "normal", NotificationUrgency::Normal), 1),
            PopupDecision::Suppress(SuppressReason::DoNotDisturb)
        );
        assert_eq!(
            history.record(view("a", "crit", NotificationUrgency::Critical), 2),
            PopupDecision::Show
        );
        assert_eq!(history.len(), 3);

        history.set_dnd(false);
        assert_eq!(
            history.record(view("a", "normal", NotificationUrgency::Normal), 3),
            PopupDecision::Show
        );
    }

    #[test]
    fn muted_app_never_pops_up_even_critical_but_is_recorded() {
        let mut history = NotificationHistory::new(10);
        assert!(history.set_app_muted("spam", true));
        assert!(history.is_app_muted("spam"));

        assert_eq!(
            history.record(view("spam", "x", NotificationUrgency::Critical), 0),
            PopupDecision::Suppress(SuppressReason::AppMuted)
        );
        assert_eq!(
            history.record(view("other", "y", NotificationUrgency::Normal), 1),
            PopupDecision::Show
        );
        assert_eq!(history.len(), 2);

        let groups = history.groups();
        let spam = groups
            .iter()
            .find(|group| group.app_name == "spam")
            .unwrap();
        assert!(spam.muted);

        assert!(history.set_app_muted("spam", false));
        assert_eq!(
            history.record(view("spam", "z", NotificationUrgency::Normal), 2),
            PopupDecision::Show
        );
    }

    #[test]
    fn recorded_entries_drop_decoded_images_but_keep_text() {
        let mut history = NotificationHistory::new(10);
        let mut with_image = view("chat", "hi", NotificationUrgency::Normal);
        with_image.image = Some(crate::notifications::NotificationImage {
            width: 512,
            height: 512,
            rgba: vec![0; 512 * 512 * 4].into(),
        });
        history.record(with_image, 1);
        let kept = history.entries().next().expect("one entry");
        assert!(kept.view.image.is_none());
        assert_eq!(kept.view.summary, "hi");
    }

    #[test]
    fn text_budget_evicts_oldest_and_counter_tracks_retained_entries() {
        let mut history = NotificationHistory::new(1000);
        // Escaped tabs cost two bytes each, so 100 fields genuinely exceed the 256 KiB budget.
        let summary = "\t".repeat(8192);
        for index in 0..100u64 {
            let mut big = view("app", &summary, NotificationUrgency::Normal);
            big.body = format!("{index}");
            history.record(big, index);
        }
        assert!(history.text_bytes() <= MAX_HISTORY_TEXT_BYTES);
        assert!(history.len() < 100 && !history.is_empty());
        let retained: usize = history
            .entries()
            .map(|entry| entry_text_bytes(&entry.view))
            .sum();
        assert_eq!(history.text_bytes(), retained);
        // Newest survives; eviction removed the oldest first.
        // `entries()` is newest-first.
        assert_eq!(
            history
                .entries()
                .next()
                .map(|entry| entry.view.body.as_str()),
            Some("99")
        );
        let newest_seq = history
            .entries()
            .next()
            .map(|entry| entry.seq)
            .expect("newest");
        assert!(history.remove(newest_seq));
        assert_eq!(
            history.text_bytes(),
            history
                .entries()
                .map(|entry| entry_text_bytes(&entry.view))
                .sum::<usize>()
        );
        history.clear();
        assert_eq!(history.text_bytes(), 0);
    }

    #[test]
    fn mute_set_is_bounded() {
        let mut history = NotificationHistory::new(1);
        for index in 0..MAX_MUTED_APPS {
            assert!(history.set_app_muted(&format!("app{index}"), true));
        }
        assert!(!history.set_app_muted("one-more", true));
        // Re-muting an existing app is not growth and still succeeds.
        assert!(history.set_app_muted("app0", true));
    }

    #[test]
    fn remove_and_clear_address_entries_by_seq() {
        let mut history = NotificationHistory::new(10);
        history.record(view("a", "1", NotificationUrgency::Normal), 0); // seq 1
        history.record(view("a", "2", NotificationUrgency::Normal), 1); // seq 2
        assert!(history.remove(1));
        assert!(!history.remove(1));
        assert_eq!(history.len(), 1);
        history.clear();
        assert_eq!(history.len(), 0);
        assert_eq!(history.groups().len(), 0);
    }

    #[test]
    fn revision_advances_only_on_observable_change() {
        let mut history = NotificationHistory::new(4);
        let start = history.revision();
        history.set_dnd(false);
        assert_eq!(history.revision(), start);
        history.set_dnd(true);
        let after_dnd = history.revision();
        assert!(after_dnd > start);
        history.set_app_muted("never", false);
        assert_eq!(history.revision(), after_dnd);
        history.record(view("a", "1", NotificationUrgency::Normal), 0);
        assert!(history.revision() > after_dnd);
    }

    #[test]
    fn encode_decode_round_trips_entries_dnd_and_mutes() {
        let mut history = NotificationHistory::new(10);
        history.set_dnd(true);
        history.set_app_muted("spam\tapp", true);
        history.record(
            NotificationView {
                id: 9,
                app_name: "chat\\x".to_owned(),
                app_key: None,
                summary: "line1\nline2".to_owned(),
                body: "tab\there\r".to_owned(),
                urgency: NotificationUrgency::Critical,
                progress: Some(40),
                actions: Vec::new(),
                default_action: false,
                image: None,
                icon_name: None,
            },
            1234,
        );
        history.record(view("mail", "m", NotificationUrgency::Low), 5678);

        let restored = NotificationHistory::decode(&history.encode(), 10);
        assert!(restored.dnd());
        assert!(restored.is_app_muted("spam\tapp"));
        assert_eq!(restored.revision(), 0);
        let entries: Vec<_> = restored.entries().collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].seq, 2);
        assert_eq!(entries[1].seq, 1);
        assert_eq!(entries[1].received_at_ms, 1234);
        assert_eq!(entries[1].view.app_name, "chat\\x");
        assert_eq!(entries[1].view.summary, "line1\nline2");
        assert_eq!(entries[1].view.body, "tab\there\r");
        assert_eq!(entries[1].view.urgency, NotificationUrgency::Critical);
        assert_eq!(entries[0].view.urgency, NotificationUrgency::Low);
    }

    #[test]
    fn decode_is_bounded_and_skips_malformed_lines() {
        let text = format!(
            "{HISTORY_HEADER}\nbogus\nentry\tx\tn\ta\tb\tc\nentry\t1\tq\ta\tb\tc\n\
             entry\t1\tn\ta\tb\n{}",
            (0..5)
                .map(|index| format!("entry\t{index}\tn\tapp\tm{index}\t\n"))
                .collect::<String>()
        );
        let restored = NotificationHistory::decode(&text, 3);
        let summaries: Vec<&str> = restored
            .entries()
            .map(|entry| entry.view.summary.as_str())
            .collect();
        assert_eq!(summaries, ["m4", "m3", "m2"]);
    }

    #[cfg(unix)]
    #[test]
    fn invalid_utf8_line_keeps_intact_entries_and_flags_rewrite() {
        let dir = test_dir("utf8");
        std::fs::create_dir_all(&dir).expect("create dir");
        let path = dir.join("history.tsv");
        let mut bytes = format!("{HISTORY_HEADER}\n").into_bytes();
        bytes.extend_from_slice(b"entry\t1\t1\tn\tmail\tfirst\t\n");
        bytes.extend_from_slice(b"entry\t2\t2\tn\tmail\tbad\xff\xfe\t\n");
        bytes.extend_from_slice(b"entry\t3\t3\tn\tmail\tthird\t\n");
        std::fs::write(&path, &bytes).expect("write history");

        let loaded = NotificationHistory::load_file(&path, 8);
        let summaries: Vec<&str> = loaded
            .entries()
            .map(|entry| entry.view.summary.as_str())
            .collect();
        assert_eq!(summaries.len(), 3, "no intact entry is discarded");
        assert_eq!(summaries[0], "third");
        assert_eq!(summaries[2], "first");
        assert!(loaded.needs_compaction, "a damaged file is rewritten clean");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_rejects_unknown_header() {
        let restored = NotificationHistory::decode("other-format\nentry\t1\tn\ta\tb\tc\n", 5);
        assert_eq!(restored.len(), 0);
    }

    #[test]
    fn save_and_load_file_round_trip_and_missing_file_is_empty() {
        let dir = std::env::temp_dir().join(format!("flamewm-history-test-{}", std::process::id()));
        let path = dir.join("notification-history.tsv");
        assert!(NotificationHistory::load_file(&path, 5).is_empty());

        let mut history = NotificationHistory::new(5);
        history.record(view("app", "saved", NotificationUrgency::Normal), 7);
        history.save_file(&path).expect("save history");
        let loaded = NotificationHistory::load_file(&path, 5);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.entries().next().unwrap().view.summary, "saved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_file_is_owner_only_0600() {
        use std::os::unix::fs::PermissionsExt;

        let dir = test_dir("mode");
        let path = dir.join("notification-history.tsv");
        let mut history = NotificationHistory::new(5);
        history.record(view("app", "private", NotificationUrgency::Normal), 1);
        history.save_file(&path).expect("save history");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_does_not_follow_symlinks_or_append_to_public_files() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = test_dir("private");
        let target = dir.join("target.tsv");
        let link = dir.join("history.tsv");
        let mut history = NotificationHistory::new(4);
        history.record(view("mail", "first", NotificationUrgency::Normal), 1);
        history.save_file(&target).unwrap();
        let original = std::fs::read_to_string(&target).unwrap();
        symlink(&target, &link).unwrap();
        assert!(NotificationHistory::load_file(&link, 4).is_empty());

        history.record(view("mail", "second", NotificationUrgency::Normal), 2);
        history.save_file(&link).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), original);
        assert!(!std::fs::symlink_metadata(&link).unwrap().is_symlink());

        std::fs::set_permissions(&link, std::fs::Permissions::from_mode(0o644)).unwrap();
        history.record(view("mail", "third", NotificationUrgency::Normal), 3);
        history.save_file(&link).unwrap();
        assert_eq!(std::fs::metadata(&link).unwrap().mode() & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn repeated_appends_keep_inode_and_revision_guard_skips_writes() {
        use std::os::unix::fs::MetadataExt;

        let dir = test_dir("append");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(8);
        for index in 0..4u64 {
            history.record(
                view("app", &format!("m{index}"), NotificationUrgency::Normal),
                index,
            );
            history.save_file(&path).expect("save");
        }
        let inode = std::fs::metadata(&path).expect("metadata").ino();
        history.record(view("app", "last", NotificationUrgency::Normal), 4);
        history.save_file(&path).expect("append");
        assert_eq!(std::fs::metadata(&path).expect("metadata").ino(), inode);
        history.save_file(&path).expect("unchanged save");
        assert_eq!(std::fs::metadata(&path).expect("metadata").ino(), inode);

        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(text.matches("entry\t").count(), 5);
        let loaded = NotificationHistory::load_file(&path, 8);
        let summaries: Vec<&str> = loaded
            .entries()
            .map(|entry| entry.view.summary.as_str())
            .collect();
        assert_eq!(summaries, ["last", "m3", "m2", "m1", "m0"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn structural_changes_compact_without_replaying_appended_entries() {
        let dir = test_dir("compact");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(10);
        history.set_dnd(true);
        assert!(history.set_app_muted("spam", true));
        for index in 0..3u64 {
            history.record(
                view("app", &format!("m{index}"), NotificationUrgency::Normal),
                index,
            );
            history.save_file(&path).expect("append");
        }
        let oldest = history.entries().last().expect("oldest").seq;
        assert!(history.remove(oldest));
        history.save_file(&path).expect("compact");

        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(text.matches("entry\t").count(), 2);
        assert_eq!(text.matches("mute\t").count(), 1);
        assert!(text.contains("dnd\t1"));
        let loaded = NotificationHistory::load_file(&path, 10);
        assert_eq!(loaded.len(), 2);
        assert!(loaded.dnd());
        assert!(loaded.is_app_muted("spam"));

        history.record(view("app", "after", NotificationUrgency::Normal), 3);
        history.save_file(&path).expect("append after compact");
        let loaded = NotificationHistory::load_file(&path, 10);
        let summaries: Vec<&str> = loaded
            .entries()
            .map(|entry| entry.view.summary.as_str())
            .collect();
        assert_eq!(summaries, ["after", "m2", "m1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn appends_respect_file_cap_and_per_entry_field_cap() {
        let dir = test_dir("caps");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(200);
        for index in 0..120u64 {
            let mut entry = view("app", &format!("m{index}"), NotificationUrgency::Normal);
            entry.body = "\t".repeat(4000);
            history.record(entry, index);
            history.save_file(&path).expect("save");
            assert!(
                std::fs::metadata(&path).expect("metadata").len() <= MAX_HISTORY_FILE_BYTES,
                "file exceeded cap at {index}"
            );
        }
        let text = std::fs::read_to_string(&path).expect("read");
        for line in text.lines().filter(|line| line.starts_with("entry\t")) {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 8);
            assert!(fields[6].chars().count() <= MAX_PERSISTED_TEXT_CHARS * 2);
        }
        let loaded = NotificationHistory::load_file(&path, 200);
        assert_eq!(
            loaded
                .entries()
                .next()
                .map(|entry| entry.view.summary.as_str()),
            Some("m119")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn torn_tail_is_compacted_before_next_append() {
        let dir = test_dir("torn");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(10);
        history.record(view("app", "first", NotificationUrgency::Normal), 1);
        history.save_file(&path).expect("save");
        {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .expect("open");
            file.write_all(b"entry\t2\tn\tapp\ttorn")
                .expect("torn tail");
        }

        let mut loaded = NotificationHistory::load_file(&path, 10);
        assert_eq!(loaded.len(), 1);
        loaded.record(view("app", "second", NotificationUrgency::Normal), 3);
        loaded.save_file(&path).expect("repair");

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(!text.contains("torn"));
        let restored = NotificationHistory::load_file(&path, 10);
        let summaries: Vec<&str> = restored
            .entries()
            .map(|entry| entry.view.summary.as_str())
            .collect();
        assert_eq!(summaries, ["second", "first"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_header_and_non_utf8_files_are_compacted_before_first_append() {
        let dir = test_dir("unreadable");
        let path = dir.join("history.tsv");
        std::fs::create_dir_all(&dir).expect("dir");

        std::fs::write(&path, b"legacy header\n").expect("legacy file");
        let mut loaded = NotificationHistory::load_file(&path, 10);
        assert!(loaded.needs_compaction);
        assert_eq!(loaded.len(), 0);
        loaded.record(view("app", "first", NotificationUrgency::Normal), 1);
        loaded.save_file(&path).expect("rewrite legacy file");
        let text = std::fs::read_to_string(&path).expect("read legacy repair");
        assert!(text.starts_with(HISTORY_HEADER));
        assert!(text.contains("first"));
        assert_eq!(NotificationHistory::load_file(&path, 10).len(), 1);

        std::fs::write(&path, b"legacy\xff\n").expect("non-utf8 file");
        let mut loaded = NotificationHistory::load_file(&path, 10);
        assert!(loaded.needs_compaction);
        assert_eq!(loaded.len(), 0);
        loaded.record(view("app", "second", NotificationUrgency::Normal), 2);
        loaded.save_file(&path).expect("rewrite non-utf8 file");
        let text = std::fs::read_to_string(&path).expect("read utf8 repair");
        assert!(text.starts_with(HISTORY_HEADER));
        assert!(text.contains("second"));
        assert_eq!(NotificationHistory::load_file(&path, 10).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn maxed_mutes_still_fit_in_history_file() {
        let dir = test_dir("max-mutes");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(200);
        for index in 0..MAX_MUTED_APPS {
            let name: String = format!("app{index}")
                .chars()
                .chain("\t".chars().cycle())
                .take(MAX_PERSISTED_MUTE_CHARS)
                .collect();
            assert!(history.set_app_muted(&name, true), "mute {index}");
        }
        assert!(!history.set_app_muted("one-more", true));
        assert!(!history.set_app_muted(&"\t".repeat(MAX_PERSISTED_MUTE_CHARS + 1), true));
        for index in 0..200u64 {
            let mut entry = view("app", "\t", NotificationUrgency::Normal);
            entry.body = "\t".repeat(MAX_PERSISTED_TEXT_CHARS);
            history.record(entry, index);
        }
        history.save_file(&path).expect("save with maxed mutes");
        assert!(
            std::fs::metadata(&path).expect("metadata").len() <= MAX_HISTORY_FILE_BYTES,
            "maxed mutes exceeded file cap"
        );
        let loaded = NotificationHistory::load_file(&path, 200);
        for index in 0..MAX_MUTED_APPS {
            let name: String = format!("app{index}")
                .chars()
                .chain("\t".chars().cycle())
                .take(MAX_PERSISTED_MUTE_CHARS)
                .collect();
            assert!(loaded.is_app_muted(&name), "restored mute {index}");
        }
        assert!(!loaded.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_load_preserves_truncated_entry_eviction() {
        let dir = test_dir("eviction-parity");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(200);
        for index in 0..150u64 {
            let mut entry = view("app", &"x".repeat(4000), NotificationUrgency::Normal);
            entry.body = format!("b{index}");
            // Not persisted: must not drive live eviction away from replayed eviction.
            entry.icon_name = Some("i".repeat(4096));
            history.record(entry, index);
        }
        let live: Vec<u64> = history.entries().map(|entry| entry.seq).collect();
        assert!(live.len() > 100, "eviction should use persisted sizes");

        history.save_file(&path).expect("save");
        let loaded = NotificationHistory::load_file(&path, 200);
        let restored: Vec<u64> = loaded.entries().map(|entry| entry.seq).collect();
        assert_eq!(restored, live);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_lines_under_valid_header_force_rewrite() {
        let dir = test_dir("malformed-lines");
        let path = dir.join("history.tsv");
        std::fs::create_dir_all(&dir).expect("dir");
        let overlong = "\t".repeat(MAX_PERSISTED_MUTE_CHARS + 1);
        let mut text = format!("{HISTORY_HEADER}\ndnd\t0\nmute\t{overlong}\n");
        text.push_str("entry\tbad\tn\ta\tb\tc\nbogus\nentry\t1\tn\tapp\tkept\t\n");
        std::fs::write(&path, text).expect("write malformed file");

        let mut loaded = NotificationHistory::load_file(&path, 10);
        assert!(
            loaded.needs_compaction,
            "dropped lines must trigger rewrite"
        );
        assert_eq!(loaded.len(), 1);
        assert!(!loaded.is_app_muted(&overlong));
        loaded.record(view("app", "after", NotificationUrgency::Normal), 2);
        loaded.save_file(&path).expect("rewrite");
        let rewritten = std::fs::read_to_string(&path).expect("read");
        assert!(rewritten.starts_with(HISTORY_HEADER));
        assert!(!rewritten.contains("bogus"));
        assert!(!rewritten.contains(&overlong));
        assert!(!NotificationHistory::load_file(&path, 10).needs_compaction);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_mutes_beyond_cap_are_dropped_and_compacted() {
        let dir = test_dir("legacy-mutes");
        let path = dir.join("history.tsv");
        std::fs::create_dir_all(&dir).expect("dir");
        let mut text = format!("{HISTORY_HEADER}\ndnd\t0\n");
        for index in 0..MAX_MUTED_APPS + 6 {
            text.push_str(&format!("mute\tlegacy-{index:03}\n"));
        }
        text.push_str("entry\t1\tn\tapp\tsaved\t\n");
        std::fs::write(&path, text).expect("write legacy file");

        let mut loaded = NotificationHistory::load_file(&path, 20);
        assert!(
            loaded.needs_compaction,
            "excess legacy mutes must trigger rewrite"
        );
        for index in 0..MAX_MUTED_APPS {
            assert!(loaded.is_app_muted(&format!("legacy-{index:03}")));
        }
        let dropped = format!("legacy-{MAX_MUTED_APPS:03}");
        assert!(!loaded.is_app_muted(&dropped));
        loaded.record(view("app", "after", NotificationUrgency::Normal), 2);
        loaded.save_file(&path).expect("compact legacy mutes");
        let rewritten = std::fs::read_to_string(&path).expect("read");
        assert_eq!(rewritten.matches("mute\t").count(), MAX_MUTED_APPS);
        assert!(!rewritten.contains(&dropped));
        let restored = NotificationHistory::load_file(&path, 20);
        assert!(!restored.needs_compaction, "rewritten file must be clean");
        assert!(restored.is_app_muted(&format!("legacy-{:03}", MAX_MUTED_APPS - 1)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn four_byte_mute_names_at_cap_fit_in_history_file() {
        let dir = test_dir("utf8-mutes");
        let path = dir.join("history.tsv");
        let mut history = NotificationHistory::new(200);
        for index in 0..MAX_MUTED_APPS {
            let name: String = format!("{index:02}")
                .chars()
                .chain("\u{1d11e}".chars().cycle())
                .take(MAX_PERSISTED_MUTE_CHARS)
                .collect();
            assert_eq!(name.chars().count(), MAX_PERSISTED_MUTE_CHARS);
            assert!(
                name.len() > 1000,
                "four-byte name must reach the worst case"
            );
            assert!(history.set_app_muted(&name, true));
        }
        for index in 0..60u64 {
            let mut entry = view("app", "\u{1d11e}", NotificationUrgency::Normal);
            entry.body = "\u{1d11e}".repeat(MAX_PERSISTED_TEXT_CHARS);
            history.record(entry, index);
        }
        history.save_file(&path).expect("save four-byte mutes");
        assert!(
            std::fs::metadata(&path).expect("metadata").len() <= MAX_HISTORY_FILE_BYTES,
            "four-byte mutes exceeded file cap"
        );
        let loaded = NotificationHistory::load_file(&path, 200);
        assert!(!loaded.needs_compaction);
        for index in 0..MAX_MUTED_APPS {
            let name: String = format!("{index:02}")
                .chars()
                .chain("\u{1d11e}".chars().cycle())
                .take(MAX_PERSISTED_MUTE_CHARS)
                .collect();
            assert!(loaded.is_app_muted(&name), "restored mute {index}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use crate::notifications::valid_app_key;

    fn keyed(app: &str, key: Option<&str>, urgency: NotificationUrgency) -> NotificationView {
        NotificationView {
            id: 0,
            app_name: app.to_owned(),
            app_key: key.map(str::to_owned),
            summary: "s".to_owned(),
            body: String::new(),
            urgency,
            progress: None,
            actions: Vec::new(),
            default_action: false,
            image: None,
            icon_name: None,
        }
    }

    #[test]
    fn mute_follows_identity_not_display_name() {
        let mut history = NotificationHistory::new(10);
        assert!(history.set_app_muted("org.one", true));
        assert_eq!(
            history.record(
                keyed("Files", Some("org.one"), NotificationUrgency::Normal),
                0
            ),
            PopupDecision::Suppress(SuppressReason::AppMuted)
        );
        assert_eq!(
            history.record(
                keyed("Files", Some("org.two"), NotificationUrgency::Normal),
                1
            ),
            PopupDecision::Show
        );
        assert_eq!(
            history.record(keyed("Files", None, NotificationUrgency::Normal), 2),
            PopupDecision::Show
        );
        // Same display name, three identities: three groups, only one muted.
        let groups = history.groups();
        assert_eq!(groups.len(), 3);
        assert_eq!(groups.iter().filter(|group| group.muted).count(), 1);
    }

    #[test]
    fn unidentified_source_is_never_muted_by_another_identity() {
        let mut history = NotificationHistory::new(10);
        assert!(history.set_app_muted("org.one", true));
        assert_eq!(
            history.popup_decision(None, NotificationUrgency::Normal),
            PopupDecision::Show
        );
    }

    #[test]
    fn identity_survives_encode_and_decode() {
        let mut history = NotificationHistory::new(10);
        assert!(history.set_app_muted("org.one", true));
        history.record(
            keyed("Files", Some("org.one"), NotificationUrgency::Normal),
            5,
        );
        history.record(keyed("Notes", None, NotificationUrgency::Normal), 6);
        let decoded = NotificationHistory::decode(&history.encode(), 10);
        assert!(decoded.is_app_muted("org.one"));
        let keys: Vec<Option<String>> = decoded
            .entries()
            .map(|entry| entry.view.app_key.clone())
            .collect();
        assert_eq!(keys, vec![None, Some("org.one".to_owned())]);
    }

    #[test]
    fn seven_field_entry_from_an_older_build_has_no_identity() {
        let text = format!(
            "{HISTORY_HEADER}\nentry\t3\t100\t{}\tFiles\tsum\tbody\n",
            urgency_code(NotificationUrgency::Normal)
        );
        let decoded = NotificationHistory::decode(&text, 10);
        assert_eq!(decoded.len(), 1);
        assert_eq!(
            decoded
                .entries()
                .next()
                .map(|entry| entry.view.app_key.clone()),
            Some(None)
        );
    }

    #[test]
    fn valid_app_key_accepts_desktop_ids_only() {
        assert_eq!(
            valid_app_key("org.flamewm.Explorer"),
            Some("org.flamewm.Explorer".to_owned())
        );
        assert_eq!(valid_app_key("firefox.desktop"), Some("firefox".to_owned()));
        for bad in [
            "",
            "..",
            "a..b",
            ".hidden",
            "has space",
            "tab\tx",
            "e\u{301}",
        ] {
            assert_eq!(valid_app_key(bad), None, "{bad:?}");
        }
        assert_eq!(valid_app_key(&"a".repeat(129)), None);
    }
}
