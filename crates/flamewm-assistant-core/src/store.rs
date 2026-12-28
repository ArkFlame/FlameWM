//! Durable chat history: append-only JSONL plus a fixed-width index, a bounded
//! in-memory window, and small atomically replaced session state.
//!
//! Files in the store directory:
//! - `history.jsonl`: one JSON object per line. Its line number is the message `seq`.
//! - `history.idx`: 28-byte little-endian records `{offset u64, len u32, seq u64, ts_ms u64}`.
//!   Rebuilt from the JSONL on open whenever it disagrees.
//! - `state.json`: `{model}`, replaced via temp file and rename. Unknown keys (such as the
//!   retired `hermes_session`/`hermes_url`) are ignored on read.
//! - `store.lock`: empty. Its exclusive `flock` is held from open until the store drops, so
//!   a second open waits (up to `LOCK_WAIT`) for the first store's final writes instead of
//!   repairing the files under them, and fails rather than block forever.
//!
//! Crash behaviour: a line is written and fsynced before its index record. On open, a
//! trailing line without `\n` or an unparseable line is truncated away, and the index is
//! rebuilt if it no longer matches.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flamewm_api::safe_config::O_NOFOLLOW;
use serde_json::{Value, json};

use crate::AssistantError;

const HISTORY_FILE: &str = "history.jsonl";
const INDEX_FILE: &str = "history.idx";
const STATE_FILE: &str = "state.json";
const LOCK_FILE: &str = "store.lock";
const INDEX_RECORD: usize = 28;
const DEFAULT_CACHE: usize = 120;
/// Message text the cache may hold, whatever its entry count. A reply can run to megabytes, so the
/// entry cap alone would let a few large messages hold a lot of memory.
const DEFAULT_CACHE_BYTES: usize = 8 * 1024 * 1024;
/// Longest an open waits for another store on the directory to close. Long enough for a closing
/// window's final fsync, short enough that no caller (the window's UI thread included) hangs on a
/// store that never closes.
const LOCK_WAIT: Duration = Duration::from_secs(2);
const LOCK_POLL: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    SystemNote,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::SystemNote => "system_note",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "user" => Self::User,
            "assistant" => Self::Assistant,
            "system_note" => Self::SystemNote,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MsgState {
    Complete,
    Partial,
    Cancelled,
    Error,
}

impl MsgState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "complete" => Self::Complete,
            "partial" => Self::Partial,
            "cancelled" => Self::Cancelled,
            "error" => Self::Error,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub seq: u64,
    pub ts_ms: u64,
    pub role: Role,
    pub text: String,
    pub session: Option<String>,
    pub turn: Option<String>,
    pub state: MsgState,
}

/// Assistant settings persisted across restarts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionState {
    /// Provider id (`ark` or `hermes`) chosen in the picker; `None` is a legacy ARK-only state.
    pub provider: Option<String>,
    /// Model id chosen in the picker; `None` means the provider default.
    pub model: Option<String>,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    offset: u64,
    len: u32,
    ts_ms: u64,
}

pub struct ChatStore {
    dir: PathBuf,
    log: File,
    index: File,
    reader: File,
    entries: Vec<Entry>,
    log_len: u64,
    cache: BTreeMap<u64, Message>,
    cache_cap: usize,
    /// Sum of the cached messages' text bytes.
    cache_bytes: usize,
    /// Window centre for eviction: the newest append or the first message of the last page.
    anchor: u64,
    session: SessionState,
    /// Exclusive lock on the store directory, held until the store drops. `None` only after a
    /// [`ChatStore::reopen`] that could not take the lock again; writes refuse until then.
    lock: Option<File>,
}

impl ChatStore {
    pub fn open(dir: &Path) -> Result<Self, AssistantError> {
        Self::open_with_cache(dir, DEFAULT_CACHE)
    }

    /// Opens or creates the store, recovering from a torn tail or a stale index. Waits up to
    /// [`LOCK_WAIT`] for another open store on `dir` (including one in this process) to close, then
    /// fails.
    pub fn open_with_cache(dir: &Path, cache_cap: usize) -> Result<Self, AssistantError> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        tighten_mode(dir, 0o700);
        // Taken before any file is read or repaired: the torn-tail truncation and the index rewrite
        // must not run while another store on this directory is still appending.
        let lock = lock_store_dir(dir)?;
        Self::open_locked(dir, cache_cap, lock)
    }

    /// Reopens the files in place after a refused append. The new handles share the directory lock
    /// (a duplicate of the same open file description), so no other open can slip in between. On
    /// error the lock and the old handles are kept; appends refuse until a reopen succeeds.
    pub fn reopen(&mut self) -> Result<(), AssistantError> {
        let lock = match self.lock.take() {
            Some(lock) => lock,
            None => lock_store_dir(&self.dir)?,
        };
        // flock belongs to the open file description, so the duplicate keeps the directory locked
        // whichever of the two handles outlives the other.
        let reopened = lock
            .try_clone()
            .map_err(AssistantError::from)
            .and_then(|dup| Self::open_locked(&self.dir, self.cache_cap, dup));
        match reopened {
            Ok(fresh) => {
                *self = fresh;
                Ok(())
            }
            Err(error) => {
                self.lock = Some(lock);
                Err(error)
            }
        }
    }

    /// Refuses to touch the files without the directory lock. Only a failed reopen can leave a store
    /// without it, and then the next reopen must succeed first.
    fn ensure_locked(&self) -> Result<(), AssistantError> {
        if self.lock.is_some() {
            Ok(())
        } else {
            Err(AssistantError::Store(
                "the history store is not locked; reopen it before writing".into(),
            ))
        }
    }

    /// Opens the files under `lock`, which must already hold the store directory lock.
    fn open_locked(dir: &Path, cache_cap: usize, lock: File) -> Result<Self, AssistantError> {
        // O_NOFOLLOW: a symlink planted at either store name fails the open instead of being
        // appended through (arch-specific value: flamewm_api::safe_config::O_NOFOLLOW).
        let log_path = dir.join(HISTORY_FILE);
        let idx_path = dir.join(INDEX_FILE);

        let entries = scan(&log_path)?;
        let valid_len = entries.last().map_or(0, |e| e.offset + u64::from(e.len));
        if fs::metadata(&log_path).map_or(0, |m| m.len()) != valid_len {
            // Same O_NOFOLLOW rule as the append handle below: a symlink here must not be truncated.
            let file = OpenOptions::new()
                .write(true)
                .custom_flags(O_NOFOLLOW)
                .open(&log_path)?;
            file.set_len(valid_len)?;
            file.sync_all()?;
        }
        let expected = encode_index(&entries);
        if fs::read(&idx_path).ok().as_deref() != Some(expected.as_slice()) {
            write_atomic(&idx_path, &expected)?;
        }

        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(O_NOFOLLOW)
            .open(&log_path)?;
        tighten_mode(&log_path, 0o600);
        let index = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(O_NOFOLLOW)
            .open(&idx_path)?;
        tighten_mode(&idx_path, 0o600);
        let reader = File::open(&log_path)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            log,
            index,
            reader,
            log_len: valid_len,
            entries,
            cache: BTreeMap::new(),
            cache_cap: cache_cap.max(1),
            cache_bytes: 0,
            anchor: 0,
            session: read_session(dir),
            lock: Some(lock),
        })
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of messages currently held in memory.
    #[must_use]
    pub fn cached(&self) -> usize {
        self.cache.len()
    }

    /// Appends one message, durable on return. Returns its `seq`.
    /// After an error the store must be reopened before further use.
    pub fn append(
        &mut self,
        role: Role,
        text: &str,
        session: Option<&str>,
        turn: Option<&str>,
        state: MsgState,
    ) -> Result<u64, AssistantError> {
        self.ensure_locked()?;
        let seq = self.entries.len() as u64;
        let ts_ms = now_ms();
        let mut line = json!({
            "v": 1,
            "seq": seq,
            "ts_ms": ts_ms,
            "role": role.as_str(),
            "text": text,
            "session": session,
            "turn": turn,
            "state": state.as_str(),
        })
        .to_string()
        .into_bytes();
        line.push(b'\n');
        let len = u32::try_from(line.len())
            .map_err(|_| AssistantError::Store("message exceeds 4 GiB".into()))?;
        let entry = Entry {
            offset: self.log_len,
            len,
            ts_ms,
        };

        self.log.write_all(&line)?;
        self.log.sync_data()?;
        self.index.write_all(&encode_record(entry, seq))?;
        self.index.sync_data()?;

        self.log_len += u64::from(len);
        self.entries.push(entry);
        self.anchor = seq;
        self.cache_insert(Message {
            seq,
            ts_ms,
            role,
            text: text.to_owned(),
            session: session.map(str::to_owned),
            turn: turn.map(str::to_owned),
            state,
        });
        Ok(seq)
    }

    /// Up to `limit` messages strictly older than `before` (all messages when `None`), oldest first.
    pub fn load_page(
        &mut self,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Message>, AssistantError> {
        let total = self.entries.len() as u64;
        let end = before.map_or(total, |b| b.min(total));
        let start = end.saturating_sub(limit as u64);
        self.anchor = start;
        (start..end).map(|seq| self.get(seq)).collect()
    }

    /// The newest `limit` messages, oldest first.
    pub fn tail(&mut self, limit: usize) -> Result<Vec<Message>, AssistantError> {
        self.load_page(None, limit)
    }

    /// The newest `limit` messages, oldest first, without moving the eviction anchor. A request
    /// window read must not evict the pages a scrolled-up viewport is showing.
    pub fn recent(&mut self, limit: usize) -> Result<Vec<Message>, AssistantError> {
        let total = self.entries.len() as u64;
        let start = total.saturating_sub(limit as u64);
        (start..total).map(|seq| self.get(seq)).collect()
    }

    #[must_use]
    pub fn session(&self) -> &SessionState {
        &self.session
    }

    /// Deletes every message and the saved model choice. Durable on return.
    pub fn clear(&mut self) -> Result<(), AssistantError> {
        self.ensure_locked()?;
        // The session reset goes first: it is the step that can fail with nothing touched yet. Had the
        // files been truncated before it, a failed reset would leave the in-memory window pointing at
        // offsets that no longer exist, and the next append would corrupt the index.
        self.set_session(SessionState::default())?;
        self.log.set_len(0)?;
        self.log.sync_all()?;
        self.index.set_len(0)?;
        self.index.sync_all()?;
        self.entries.clear();
        self.cache.clear();
        self.cache_bytes = 0;
        self.log_len = 0;
        self.anchor = 0;
        Ok(())
    }

    /// Replaces the session state atomically.
    pub fn set_session(&mut self, state: SessionState) -> Result<(), AssistantError> {
        let value = json!({"provider": state.provider, "model": state.model});
        write_atomic(&self.dir.join(STATE_FILE), value.to_string().as_bytes())?;
        self.session = state;
        Ok(())
    }

    fn get(&mut self, seq: u64) -> Result<Message, AssistantError> {
        if let Some(message) = self.cache.get(&seq) {
            return Ok(message.clone());
        }
        let entry = self.entries[seq as usize];
        let mut buf = vec![0u8; entry.len as usize];
        self.reader.read_exact_at(&mut buf, entry.offset)?;
        let message = parse_line(&buf[..buf.len() - 1], seq)?;
        self.cache_insert(message.clone());
        Ok(message)
    }

    /// Inserts a message, then evicts the entry farthest from the anchor while the cache is over its
    /// entry cap or its text budget. A message still on disk reloads on its next read.
    fn cache_insert(&mut self, message: Message) {
        self.cache_bytes += message.text.len();
        if let Some(old) = self.cache.insert(message.seq, message) {
            self.cache_bytes -= old.text.len();
        }
        while self.cache.len() > self.cache_cap || self.cache_bytes > DEFAULT_CACHE_BYTES {
            let anchor = self.anchor;
            let Some(victim) = self
                .cache
                .keys()
                .copied()
                .max_by_key(|k| k.abs_diff(anchor))
            else {
                break;
            };
            if let Some(old) = self.cache.remove(&victim) {
                self.cache_bytes -= old.text.len();
            }
        }
    }
}

/// Reads the valid prefix of the JSONL file and returns its index entries.
fn scan(path: &Path) -> Result<Vec<Entry>, AssistantError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut reader = BufReader::new(file);
    let mut entries = Vec::new();
    let mut offset = 0u64;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = reader.read_until(b'\n', &mut line)?;
        if n == 0 || line.last() != Some(&b'\n') {
            break;
        }
        let seq = entries.len() as u64;
        // A line the index cannot describe ends the valid prefix, as a corrupt one does.
        let Ok(len) = u32::try_from(n) else {
            break;
        };
        match parse_line(&line[..n - 1], seq) {
            Ok(message) => entries.push(Entry {
                offset,
                len,
                ts_ms: message.ts_ms,
            }),
            Err(_) => break,
        }
        offset += n as u64;
    }
    Ok(entries)
}

fn parse_line(bytes: &[u8], expected_seq: u64) -> Result<Message, AssistantError> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|e| AssistantError::Store(format!("corrupt history line: {e}")))?;
    let bad = || AssistantError::Store("history line has missing or invalid fields".into());
    let text_of = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    if value.get("v").and_then(Value::as_u64) != Some(1) {
        return Err(bad());
    }
    let seq = value.get("seq").and_then(Value::as_u64).ok_or_else(bad)?;
    if seq != expected_seq {
        return Err(bad());
    }
    Ok(Message {
        seq,
        ts_ms: value.get("ts_ms").and_then(Value::as_u64).ok_or_else(bad)?,
        role: text_of("role")
            .as_deref()
            .and_then(Role::parse)
            .ok_or_else(bad)?,
        text: text_of("text").ok_or_else(bad)?,
        session: text_of("session"),
        turn: text_of("turn"),
        state: text_of("state")
            .as_deref()
            .and_then(MsgState::parse)
            .ok_or_else(bad)?,
    })
}

fn encode_record(entry: Entry, seq: u64) -> [u8; INDEX_RECORD] {
    let mut out = [0u8; INDEX_RECORD];
    out[0..8].copy_from_slice(&entry.offset.to_le_bytes());
    out[8..12].copy_from_slice(&entry.len.to_le_bytes());
    out[12..20].copy_from_slice(&seq.to_le_bytes());
    out[20..28].copy_from_slice(&entry.ts_ms.to_le_bytes());
    out
}

fn encode_index(entries: &[Entry]) -> Vec<u8> {
    entries
        .iter()
        .enumerate()
        .flat_map(|(seq, entry)| encode_record(*entry, seq as u64))
        .collect()
}

fn read_session(dir: &Path) -> SessionState {
    let value = fs::read(dir.join(STATE_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let Some(value) = value else {
        return SessionState::default();
    };
    let field = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    SessionState {
        provider: field("provider"),
        model: field("model"),
    }
}

/// Tightens an existing path from a looser mode (an upgrading user) to `mode`.
///
/// Only a regular file or a directory is changed. The change is made on a handle opened without
/// following links, so a symlink planted at a store name keeps its target's mode.
///
/// Best effort: the store stays usable when the chmod is refused.
fn tighten_mode(path: &Path, mode: u32) {
    // The link check comes first: opening a FIFO would block the caller.
    let Ok(link) = fs::symlink_metadata(path) else {
        return;
    };
    if !(link.is_file() || link.is_dir()) {
        return;
    }
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)
    else {
        return;
    };
    let Ok(meta) = file.metadata() else {
        return;
    };
    if meta.permissions().mode() & 0o777 != mode {
        let _ = file.set_permissions(fs::Permissions::from_mode(mode));
    }
}

/// Writes through a temp file, fsyncs it, renames over `path`, then fsyncs the directory.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), AssistantError> {
    // A unique sibling created with `create_new` (O_EXCL): a fixed `<name>.tmp` could be a planted
    // symlink followed by `truncate`, or another writer's in-flight file.
    static TEMP_ID: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        tighten_mode(&tmp, 0o600);
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(error.into());
    }
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

/// Takes the exclusive lock on the store directory's lock file. Waits up to [`LOCK_WAIT`] for another
/// open store on the directory to close, then fails: a caller that holds a UI thread or a store mutex
/// must never wait without end. `O_NOFOLLOW`: a symlink planted at the lock name fails the open.
fn lock_store_dir(dir: &Path) -> Result<File, AssistantError> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(dir.join(LOCK_FILE))?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(LOCK_POLL);
            }
            Err(TryLockError::WouldBlock) => {
                return Err(AssistantError::Store(
                    "the chat history is in use by another assistant window".into(),
                ));
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_dir;

    fn texts(messages: &[Message]) -> Vec<&str> {
        messages.iter().map(|m| m.text.as_str()).collect()
    }

    #[test]
    fn append_reopen_tail_and_paging() {
        let dir = test_dir("store-roundtrip");
        {
            let mut store = ChatStore::open(&dir).unwrap();
            for i in 0..5 {
                let seq = store
                    .append(
                        Role::User,
                        &format!("m{i}"),
                        Some("s1"),
                        Some("t"),
                        MsgState::Complete,
                    )
                    .unwrap();
                assert_eq!(seq, i);
            }
            store
                .append(
                    Role::Assistant,
                    "héllo\nworld",
                    None,
                    None,
                    MsgState::Partial,
                )
                .unwrap();
        }
        let mut store = ChatStore::open(&dir).unwrap();
        assert_eq!(store.len(), 6);
        let tail = store.tail(2).unwrap();
        assert_eq!(texts(&tail), vec!["m4", "héllo\nworld"]);
        assert_eq!(tail[1].role, Role::Assistant);
        assert_eq!(tail[1].state, MsgState::Partial);
        assert_eq!(tail[0].session.as_deref(), Some("s1"));
        let older = store.load_page(Some(4), 3).unwrap();
        assert_eq!(texts(&older), vec!["m1", "m2", "m3"]);
        assert_eq!(store.load_page(Some(0), 3).unwrap(), vec![]);
    }

    #[test]
    fn torn_tail_is_truncated_and_store_keeps_working() {
        let dir = test_dir("store-torn");
        {
            let mut store = ChatStore::open(&dir).unwrap();
            store
                .append(Role::User, "kept", None, None, MsgState::Complete)
                .unwrap();
        }
        let log = dir.join(HISTORY_FILE);
        let mut bytes = fs::read(&log).unwrap();
        bytes.extend_from_slice(b"{\"v\":1,\"seq\":1,\"ts_m");
        fs::write(&log, bytes).unwrap();

        let mut store = ChatStore::open(&dir).unwrap();
        assert_eq!(store.len(), 1);
        let seq = store
            .append(Role::Assistant, "next", None, None, MsgState::Complete)
            .unwrap();
        assert_eq!(seq, 1);
        drop(store);
        let mut store = ChatStore::open(&dir).unwrap();
        assert_eq!(texts(&store.tail(10).unwrap()), vec!["kept", "next"]);
    }

    #[test]
    fn torn_tail_never_truncates_through_a_symlink() {
        let dir = test_dir("store-symlink-truncate");
        let outside = dir.join("outside.txt");
        fs::write(&outside, b"not a history line").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join(HISTORY_FILE)).unwrap();
        assert!(ChatStore::open(&dir).is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"not a history line");
    }

    #[test]
    fn tighten_mode_never_chmods_through_a_symlink() {
        let dir = test_dir("store-symlink-mode");
        let outside = dir.join("outside.txt");
        fs::write(&outside, b"x").unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o644)).unwrap();
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        tighten_mode(&link, 0o600);
        assert_eq!(
            fs::metadata(&outside).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    fn stale_or_missing_index_is_rebuilt() {
        let dir = test_dir("store-index");
        {
            let mut store = ChatStore::open(&dir).unwrap();
            store
                .append(Role::User, "a", None, None, MsgState::Complete)
                .unwrap();
            store
                .append(Role::User, "b", None, None, MsgState::Complete)
                .unwrap();
        }
        fs::remove_file(dir.join(INDEX_FILE)).unwrap();
        let mut store = ChatStore::open(&dir).unwrap();
        assert_eq!(texts(&store.tail(10).unwrap()), vec!["a", "b"]);
        assert_eq!(
            fs::metadata(dir.join(INDEX_FILE)).unwrap().len(),
            2 * INDEX_RECORD as u64
        );
        drop(store);

        fs::write(dir.join(INDEX_FILE), b"garbage").unwrap();
        let mut store = ChatStore::open(&dir).unwrap();
        assert_eq!(texts(&store.tail(10).unwrap()), vec!["a", "b"]);
    }

    #[test]
    fn window_is_bounded_and_pages_reload_from_disk() {
        let dir = test_dir("store-window");
        let mut store = ChatStore::open_with_cache(&dir, 3).unwrap();
        for i in 0..10 {
            store
                .append(Role::User, &format!("n{i}"), None, None, MsgState::Complete)
                .unwrap();
        }
        assert!(store.cached() <= 3);
        let first = store.load_page(Some(4), 4).unwrap();
        assert_eq!(texts(&first), vec!["n0", "n1", "n2", "n3"]);
        assert!(store.cached() <= 3);
        assert_eq!(texts(&store.load_page(None, 2).unwrap()), vec!["n8", "n9"]);
    }

    #[test]
    fn recent_read_does_not_move_the_eviction_anchor() {
        let dir = test_dir("store-recent");
        let mut store = ChatStore::open_with_cache(&dir, 3).unwrap();
        for i in 0..10 {
            store
                .append(Role::User, &format!("n{i}"), None, None, MsgState::Complete)
                .unwrap();
        }
        // The scrolled-up page is cached around seq 0..=2 and the anchor sits there.
        store.load_page(Some(3), 3).unwrap();
        let (anchor, cached) = (store.anchor, store.cached());
        assert_eq!(texts(&store.recent(2).unwrap()), vec!["n8", "n9"]);
        assert_eq!(store.anchor, anchor);
        assert_eq!(store.cached(), cached);
    }

    #[test]
    fn cache_stays_within_its_text_budget_and_reloads_evicted_messages() {
        let dir = test_dir("store-cache-bytes");
        let mut store = ChatStore::open(&dir).unwrap();
        let big = "y".repeat(DEFAULT_CACHE_BYTES / 2 + 1);
        for _ in 0..4 {
            store
                .append(Role::Assistant, &big, None, None, MsgState::Complete)
                .unwrap();
        }
        assert!(store.cache_bytes <= DEFAULT_CACHE_BYTES);
        assert!(store.cached() <= 1);
        let all = store.load_page(None, 4).unwrap();
        assert_eq!(all.len(), 4);
        assert!(all.iter().all(|message| message.text == big));
        assert!(store.cache_bytes <= DEFAULT_CACHE_BYTES);
        store.clear().unwrap();
        assert_eq!(store.cache_bytes, 0);
    }

    #[test]
    fn session_state_round_trip() {
        let dir = test_dir("store-session");
        {
            let mut store = ChatStore::open(&dir).unwrap();
            assert_eq!(store.session(), &SessionState::default());
            store
                .set_session(SessionState {
                    provider: Some("ark".into()),
                    model: Some("flash".into()),
                })
                .unwrap();
        }
        let store = ChatStore::open(&dir).unwrap();
        assert_eq!(store.session().model.as_deref(), Some("flash"));
        assert_eq!(store.session().provider.as_deref(), Some("ark"));
        let leftovers = fs::read_dir(&dir)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .is_ok_and(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            })
            .count();
        assert_eq!(leftovers, 0, "an atomic write leaves no temp file behind");
        // The directory lock is held while this store lives, so it must go before the next open.
        drop(store);
        // A legacy state file with retired Hermes keys still loads its model.
        std::fs::write(
            dir.join("state.json"),
            br#"{"hermes_session":"s","hermes_url":"http://x","model":"pro"}"#,
        )
        .unwrap();
        let legacy = ChatStore::open(&dir).unwrap();
        assert_eq!(legacy.session().model.as_deref(), Some("pro"));
        assert_eq!(legacy.session().provider, None);
    }

    /// A second handle on the lock file. `flock` conflicts across open file descriptions, so this
    /// probe sees the lock even though it is taken from the same process.
    fn lock_probe(dir: &Path) -> File {
        OpenOptions::new()
            .write(true)
            .open(dir.join(LOCK_FILE))
            .unwrap()
    }

    #[test]
    fn directory_lock_is_held_until_the_store_drops() {
        let dir = test_dir("store-dir-lock");
        let store = ChatStore::open(&dir).unwrap();
        let probe = lock_probe(&dir);
        assert!(probe.try_lock().is_err());
        drop(store);
        assert!(probe.try_lock().is_ok());
    }

    #[test]
    fn open_gives_up_after_the_bounded_wait_while_another_store_holds_the_lock() {
        let dir = test_dir("store-lock-wait");
        let _held = ChatStore::open(&dir).unwrap();
        let started = Instant::now();
        assert!(ChatStore::open(&dir).is_err());
        assert!(started.elapsed() >= LOCK_WAIT);
    }

    #[test]
    fn reopen_keeps_the_directory_lock_and_the_messages() {
        let dir = test_dir("store-reopen-lock");
        let mut store = ChatStore::open(&dir).unwrap();
        store
            .append(Role::User, "a", None, None, MsgState::Complete)
            .unwrap();
        store.reopen().unwrap();
        assert_eq!(texts(&store.tail(10).unwrap()), vec!["a"]);
        let seq = store
            .append(Role::User, "b", None, None, MsgState::Complete)
            .unwrap();
        assert_eq!(seq, 1);
        let probe = lock_probe(&dir);
        assert!(probe.try_lock().is_err());
        drop(store);
        // The probe's own lock would make the reopen below wait forever, so release it first.
        assert!(probe.try_lock().is_ok());
        drop(probe);
        let mut store = ChatStore::open(&dir).unwrap();
        assert_eq!(texts(&store.tail(10).unwrap()), vec!["a", "b"]);
    }

    #[test]
    fn clear_removes_messages_and_session_durably() {
        let dir = test_dir("store-clear");
        {
            let mut store = ChatStore::open(&dir).unwrap();
            store
                .append(Role::User, "gone", Some("s"), None, MsgState::Complete)
                .unwrap();
            store
                .set_session(SessionState {
                    provider: Some("hermes".into()),
                    model: Some("lite".into()),
                })
                .unwrap();
            store.clear().unwrap();
            assert_eq!(store.len(), 0);
            assert_eq!(store.session().model, None);
            let seq = store
                .append(Role::User, "fresh", None, None, MsgState::Complete)
                .unwrap();
            assert_eq!(seq, 0);
        }
        let mut store = ChatStore::open(&dir).unwrap();
        assert_eq!(texts(&store.tail(10).unwrap()), vec!["fresh"]);
        assert_eq!(store.session().model, None);
    }
}
