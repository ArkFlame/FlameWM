//! Inline command prediction (zsh-autosuggestions style). Every terminal window shares one "most used" store file;
//! a trie keeps, for each prefix, the best full command in its subtree (most uses, ties to the most recent), so a
//! lookup walks the prefix only. Other windows' new lines are read from the file's offset when the user types, at
//! most once a second. The typed line is tracked from the keys the child receives (`LineInput`).
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, flock};

use crate::keys::Mods;

const MAX_COMMAND_BYTES: usize = 4096;
/// Shell history read at first run: only the last bytes, so a huge file costs little.
const SEED_CAP_BYTES: u64 = 2 << 20;
/// The store is rewritten with aggregated counts once it grows past this.
const COMPACT_BYTES: u64 = 1 << 20;
/// Largest part of the store read into memory at once. The writer keeps the live store near
/// `COMPACT_BYTES`; anything above this budget is read from its newest bytes only.
const MAX_STORE_BYTES: u64 = 4 * COMPACT_BYTES;
/// One incremental `sync` read: at least the normal compacted store, so a healthy store still loads
/// in one pass, while a pathological unread tail never allocates more than this.
const SYNC_READ_BYTES: u64 = COMPACT_BYTES;
const HEAD_BYTES: usize = 64;
/// Owner-only: the store records typed commands.
const PRIVATE_MODE: u32 = 0o600;
const REFRESH_EVERY: Duration = Duration::from_secs(1);
/// Commands containing these (lowercase) are never stored.
const SECRET_MARKERS: [&str; 14] = [
    "password",
    "passwd",
    "passphrase",
    "secret=",
    "token=",
    "api_key",
    "apikey",
    "api-key",
    "access_key",
    "private_key",
    "authorization",
    "bearer ",
    "credential",
    "--pass",
];
/// Words that mark a variable name, long option or `-u user:pass` value as a credential.
const SECRET_WORDS: [&str; 7] = [
    "pass",
    "pwd",
    "secret",
    "token",
    "key",
    "auth",
    "credential",
];

/// Programs whose `-p<value>` takes a port or a `host:container` mapping, not a password.
const PORT_FLAG_TOOLS: &[&str] = &[
    "ssh", "scp", "sftp", "docker", "podman", "nc", "ncat", "socat", "psql",
];

/// Ordering of a command: uses first, then recency (the sequence number of its last line).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    count: u64,
    seq: u64,
}

/// Most commands the trie keeps. Past twice this, `Trie::add` rebuilds it from the highest-ranked half.
const MAX_COMMANDS: usize = 4000;

#[derive(Default)]
struct Node {
    /// A short list: most prefixes have one or two children, so a map per node costs far more than its entries.
    children: Vec<(char, usize)>,
    /// Best command strictly below this prefix (a command equal to the prefix is not a suggestion for it).
    best: Option<(Rank, usize)>,
    /// Id of the command that ends exactly at this prefix, so an exact lookup needs no side map.
    exact: Option<usize>,
}

struct Command {
    text: String,
    rank: Rank,
}

/// Prefix trie over commands. Each node caches the best strict extension and the command ending there, so both
/// suggestions and use counts cost O(prefix length) with no second index of copied command strings.
pub struct Trie {
    nodes: Vec<Node>,
    commands: Vec<Command>,
}

impl Default for Trie {
    fn default() -> Self {
        Self {
            nodes: vec![Node::default()],
            commands: Vec::new(),
        }
    }
}

impl Trie {
    /// Adds `uses` to `text` and marks it as used at sequence `seq` (later than every earlier use).
    pub fn add(&mut self, text: &str, uses: u64, seq: u64) {
        // First walk: find or create the node the command ends on, then update or insert its rank.
        let mut node = 0;
        for c in text.chars() {
            node = if let Some(next) = self.child(node, c) {
                next
            } else {
                self.nodes.push(Node::default());
                let next = self.nodes.len() - 1;
                self.nodes[node].children.push((c, next));
                next
            };
        }
        let id = if let Some(id) = self.nodes[node].exact {
            let command = &mut self.commands[id];
            command.rank = Rank {
                count: command.rank.count.saturating_add(uses),
                seq,
            };
            id
        } else {
            let id = self.commands.len();
            self.commands.push(Command {
                text: text.to_owned(),
                rank: Rank { count: uses, seq },
            });
            self.nodes[node].exact = Some(id);
            id
        };
        // Second walk: only ranks grow, so this command replaces the cached best of each prefix unless another
        // command still outranks it.
        let rank = self.commands[id].rank;
        let mut node = 0;
        for c in text.chars() {
            let slot = &mut self.nodes[node].best;
            if slot.is_none_or(|(best, best_id)| best_id == id || rank > best) {
                *slot = Some((rank, id));
            }
            node = self.child(node, c).unwrap_or(node);
        }
        if self.commands.len() > 2 * MAX_COMMANDS {
            self.prune();
        }
    }

    fn child(&self, node: usize, c: char) -> Option<usize> {
        self.nodes[node]
            .children
            .iter()
            .find(|(ch, _)| *ch == c)
            .map(|&(_, next)| next)
    }

    /// Rebuilds the trie from the `MAX_COMMANDS` highest-ranked commands, so the store stays bounded.
    fn prune(&mut self) {
        let mut kept: Vec<(Rank, String)> = self
            .commands
            .drain(..)
            .map(|command| (command.rank, command.text))
            .collect();
        kept.sort_by_key(|k| std::cmp::Reverse(k.0));
        kept.truncate(MAX_COMMANDS);
        *self = Self::default();
        for (rank, text) in kept {
            self.add(&text, rank.count, rank.seq);
        }
    }

    /// The best stored command that starts with `prefix` and is longer than it.
    #[must_use]
    pub fn best_extension(&self, prefix: &str) -> Option<&str> {
        let mut node = 0;
        for c in prefix.chars() {
            node = self.child(node, c)?;
        }
        let (_, id) = self.nodes[node].best?;
        Some(&self.commands[id].text)
    }

    #[must_use]
    pub fn uses(&self, text: &str) -> Option<u64> {
        let mut node = 0;
        for c in text.chars() {
            node = self.child(node, c)?;
        }
        self.nodes[node]
            .exact
            .map(|id| self.commands[id].rank.count)
    }
}

/// Whether a command may be stored: not blank, not space-prefixed (HISTCONTROL=ignorespace), short, single line,
/// and free of obvious secret markers.
#[must_use]
pub fn admissible(command: &str) -> bool {
    if command.trim().is_empty()
        || command.len() > MAX_COMMAND_BYTES
        || command.starts_with([' ', '\t'])
    {
        return false;
    }
    if command.contains(['\n', '\r']) {
        return false;
    }
    !secret_bearing(command)
}

/// Whether a command line carries a credential: secret words in the text, `scheme://user:pass@host`, a secret
/// assignment (`export TOKEN=x`, `KEY=x cmd`), a secret-named long option, `-p<pass>`, `-u user:pass`, or `sudo -S`.
#[must_use]
pub fn secret_bearing(command: &str) -> bool {
    // Most commands are already lowercase; only pay for a lowered copy when one is actually needed.
    let lowered;
    let lower = if command.bytes().any(|byte| byte.is_ascii_uppercase()) {
        lowered = command.to_ascii_lowercase();
        &lowered
    } else {
        command
    };
    if SECRET_MARKERS.iter().any(|marker| lower.contains(marker)) || url_with_credentials(lower) {
        return true;
    }
    let has_sudo = lower.split_whitespace().any(|word| word == "sudo");
    // `ssh -p2222` and `docker run -p8080:80` name a port, not a password. Only a plain port value of a
    // single command run by one of those tools is exempt from the `-p<value>` rule; chained or wrapped
    // commands keep it.
    let port_flags = {
        let program = lower.split_whitespace().next().unwrap_or_default();
        let program = program.rsplit('/').next().unwrap_or_default();
        PORT_FLAG_TOOLS.contains(&program) && !lower.contains([';', '&', '|', '`', '$'])
    };
    let mut previous = "";
    for word in lower.split_whitespace() {
        let word = word.trim_matches(|c| c == '"' || c == '\'');
        let secret_name = |name: &str| SECRET_WORDS.iter().any(|secret| name.contains(secret));
        if let Some((name, _)) = word.split_once('=')
            && !name.is_empty()
            && secret_name(name.trim_start_matches("--"))
        {
            return true;
        }
        if let Some(long) = word.strip_prefix("--")
            && secret_name(long.split('=').next().unwrap_or_default())
        {
            return true;
        }
        if word.len() > 2 && word.starts_with("-p") && !(port_flags && port_value(&word[2..])) {
            return true;
        }
        if has_sudo && word.starts_with('-') && !word.starts_with("--") && word.contains('s') {
            return true;
        }
        if matches!(previous, "-u" | "--user") && word.contains(':') {
            return true;
        }
        previous = word;
    }
    false
}

/// `8080` or `8080:80`: digits, optionally `:`-separated, as a port or a port mapping is written.
fn port_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .split(':')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// `scheme://user:password@host` in any word of an already lowercased line.
fn url_with_credentials(lower: &str) -> bool {
    lower.match_indices("://").any(|(at, _)| {
        let rest = &lower[at + 3..];
        let authority = rest
            .split(['/', ' ', '\t', '"', '\''])
            .next()
            .unwrap_or_default();
        authority
            .split_once('@')
            .is_some_and(|(userinfo, _)| userinfo.contains(':'))
    })
}

/// Appends `text` with backslash, newline, tab and carriage return escaped. One pass, so seeding a large shell
/// history or recording a command does not allocate a fresh string per replaced character class.
fn escape_into(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
}

fn unescape(text: &str) -> Cow<'_, str> {
    if !text.contains('\\') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    Cow::Owned(out)
}

/// Folds store lines (`count<TAB>escaped command`) into one line per command, counts summed and ordered by last
/// use, so file order keeps meaning recency. Lines that fail the filter or do not parse are dropped.
fn compact_lines(text: &str) -> String {
    let mut totals: HashMap<String, (u64, usize)> = HashMap::new();
    for (index, line) in text.lines().enumerate() {
        let Some((count, escaped)) = line.split_once('\t') else {
            continue;
        };
        let Ok(uses) = count.parse::<u64>() else {
            continue;
        };
        let command = unescape(escaped);
        if uses == 0 || !admissible(&command) {
            continue;
        }
        if let Some(entry) = totals.get_mut(&*command) {
            // A hand-edited store can carry huge counts; saturate instead of overflowing.
            entry.0 = entry.0.saturating_add(uses);
            entry.1 = index;
        } else {
            totals.insert(command.into_owned(), (uses, index));
        }
    }
    let mut ordered: Vec<(usize, u64, String)> = totals
        .into_iter()
        .map(|(text, (uses, last))| (last, uses, text))
        .collect();
    ordered.sort_unstable_by_key(|entry| entry.0);
    let mut out = String::new();
    for (_, uses, command) in ordered {
        use std::fmt::Write as _;
        let _ = write!(out, "{uses}\t");
        escape_into(&mut out, &command);
        out.push('\n');
    }
    out
}

/// Reads the last `SEED_CAP_BYTES` of a shell history file and returns store lines (one use each). zsh extended
/// entries (`: time:dur;command`), plain zsh and bash lines are accepted; multi-line entries and bash timestamps are
/// skipped.
fn shell_history_lines(path: &Path) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let Ok(meta) = file.metadata() else {
        return String::new();
    };
    let start = meta.len().saturating_sub(SEED_CAP_BYTES);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    // A cut in the middle of the file starts with a partial line; drop it.
    let body = if start > 0 {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &text
    };
    let mut out = String::new();
    let mut continued = false;
    for line in body.lines() {
        let was_continued = std::mem::replace(&mut continued, line.ends_with('\\'));
        if was_continued || continued || line.starts_with('#') {
            continue;
        }
        let command = match line
            .strip_prefix(": ")
            .and_then(|rest| rest.split_once(';'))
        {
            Some((_, command)) => command,
            None => line,
        };
        if admissible(command) {
            out.push_str("1\t");
            escape_into(&mut out, command);
            out.push('\n');
        }
    }
    out
}

/// Appends one store line under an exclusive lock and returns the store size after the write, so the caller needs
/// no second look at the path. If a compaction replaced the file while waiting for the lock, the write retries on
/// the new file.
fn append(path: &Path, line: &str) -> io::Result<u64> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    for _ in 0..5 {
        // 0600 on creation: the store holds typed commands, which can name hosts, paths and secrets.
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(PRIVATE_MODE)
            .open(path)?;
        flock(file.as_fd(), FlockOperation::LockExclusive)?;
        let same_file = match (fs::metadata(path), file.metadata()) {
            (Ok(current), Ok(open)) => current.dev() == open.dev() && current.ino() == open.ino(),
            _ => false,
        };
        if same_file {
            file.write_all(line.as_bytes())?;
            return Ok(file.metadata()?.len());
        }
    }
    Err(io::Error::other("terminal history file kept changing"))
}

/// Reads at most the newest `budget` bytes of `file`, given the file length `len`. When the start is
/// cut, the partial first line is dropped, so the caller only sees whole store lines.
fn read_tail(file: &mut File, len: u64, budget: u64) -> io::Result<Vec<u8>> {
    let start = len.saturating_sub(budget);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    Read::by_ref(file).take(budget).read_to_end(&mut bytes)?;
    if start > 0 {
        let cut = bytes
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(bytes.len(), |at| at + 1);
        bytes.drain(..cut);
    }
    Ok(bytes)
}

/// Keeps the current store bytes as a `.corrupt-<epoch>` sibling using a hard link, so `path` still
/// exists until the caller's atomic replace. A rename here would let a concurrent append create a
/// second store that the replace would then clobber. Returns the copy when one was made.
fn preserve_oversized(path: &Path) -> Option<PathBuf> {
    let epoch = flamewm_api::safe_config::now_epoch_secs();
    for attempt in 0..=u16::MAX {
        let candidate = flamewm_api::safe_config::corrupt_name(path, epoch, attempt)?;
        if fs::symlink_metadata(&candidate).is_ok() {
            continue;
        }
        match fs::hard_link(path, &candidate) {
            Ok(()) => return Some(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    None
}

/// One stderr notice per process when an oversized store keeps only its newest entries. The full
/// original is named when it could be preserved.
fn report_cut(path: &Path, len: u64, preserved: Option<&Path>) {
    static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if REPORTED.swap(true, Ordering::Relaxed) {
        return;
    }
    match preserved {
        Some(copy) => eprintln!(
            "terminal history: {} is {len} bytes; keeping the newest {MAX_STORE_BYTES} bytes, full file preserved at {}",
            path.display(),
            copy.display()
        ),
        None => eprintln!(
            "terminal history: {} is {len} bytes; keeping the newest {MAX_STORE_BYTES} bytes",
            path.display()
        ),
    }
}

/// Rewrites the store with aggregated counts while holding its lock, so no append is lost. Only the
/// newest `MAX_STORE_BYTES` are read; an oversized store keeps those entries and the older bytes are
/// preserved beside it instead of being lost silently.
fn compact(path: &Path) -> io::Result<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    flock(file.as_fd(), FlockOperation::LockExclusive)?;
    let len = file.metadata()?.len();
    let bytes = read_tail(&mut file, len, MAX_STORE_BYTES)?;
    let body = compact_lines(&String::from_utf8_lossy(&bytes));
    // Link the old bytes aside before the replace, while `path` still names the original inode.
    let preserved = if len > MAX_STORE_BYTES {
        preserve_oversized(path)
    } else {
        None
    };
    let result = flamewm_api::safe_config::atomic_write_private(path, &body);
    if len > MAX_STORE_BYTES {
        report_cut(path, len, preserved.as_deref());
    }
    result
}

/// Drops group and other access from an existing store. Only the mode bits are read and changed, never the contents.
fn restrict_existing(path: &Path) -> io::Result<()> {
    let meta = fs::metadata(path)?;
    // Group and other bits are the low six: no set bit below bit 6 means owner-only.
    if meta.permissions().mode().trailing_zeros() >= 6 {
        return Ok(());
    }
    fs::set_permissions(path, fs::Permissions::from_mode(PRIVATE_MODE))
}

/// Rewrites the store without lines that the filter now rejects (entries stored before a rule existed, or by
/// another program), and bounds an oversized store to its newest entries. Nothing is rewritten when every line
/// passes and the store is within `MAX_STORE_BYTES`.
fn purge_filtered(path: &Path) -> io::Result<()> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len > MAX_STORE_BYTES {
        // Compaction reads only the newest budget and preserves the rest beside the store.
        drop(file);
        return compact(path);
    }
    let bytes = read_tail(&mut file, len, MAX_STORE_BYTES)?;
    drop(file);
    // Borrow the lossy decode: a valid store is not copied again just to be scanned.
    let text = String::from_utf8_lossy(&bytes);
    let stored_secret = text.lines().any(|line| {
        line.split_once('\t').is_some_and(|(count, escaped)| {
            count.parse::<u64>().is_ok_and(|uses| uses > 0) && !admissible(&unescape(escaped))
        })
    });
    if stored_secret { compact(path) } else { Ok(()) }
}

/// The store locations: `$XDG_DATA_HOME/flamewm/terminal-history` and the user's shell history files.
#[must_use]
pub fn default_locations() -> (Option<PathBuf>, Vec<PathBuf>) {
    let xdg = flamewm_api::paths::XdgDirs::from_env();
    let store = xdg
        .data_dir()
        .map(|data| data.join("flamewm/terminal-history"));
    let seeds = xdg
        .home()
        .map(|home| vec![home.join(".zsh_history"), home.join(".bash_history")])
        .unwrap_or_default();
    (store, seeds)
}

/// One unit of work for the store writer thread, run in arrival order.
enum StoreJob {
    /// One encoded store line to append (and compact when the store has grown past its trigger).
    Append(String),
    /// Answers once every earlier job has run.
    Flush(SyncSender<()>),
}

/// Owns the background writer for one store file. Appends and compactions take the store lock on that thread,
/// never on the UI thread. Lines are queued unbounded so none is dropped and their order is kept.
struct StoreWriter {
    jobs: Option<Sender<StoreJob>>,
    worker: Option<JoinHandle<()>>,
    /// Store size above which the writer compacts. Shared so the trigger can be read back.
    #[allow(dead_code)] // clippy: field never read; the compaction trigger has no reader yet
    compact_at: Arc<AtomicU64>,
}

impl StoreWriter {
    fn spawn(path: PathBuf) -> Self {
        let (jobs, inbox) = mpsc::channel::<StoreJob>();
        let compact_at = Arc::new(AtomicU64::new(COMPACT_BYTES));
        let trigger = Arc::clone(&compact_at);
        let worker = thread::Builder::new()
            .name("terminal-history".into())
            .spawn(move || run_store_writer(&path, &inbox, &trigger))
            .ok();
        Self {
            jobs: Some(jobs),
            worker,
            compact_at,
        }
    }
}

impl Drop for StoreWriter {
    fn drop(&mut self) {
        // Closing the channel lets the writer run every queued line first: dropping the window flushes.
        self.jobs.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The writer loop. Keeps the same trigger as the old in-line path: compact when an append leaves the store above
/// the trigger, then move the trigger to twice the compacted size (never below `COMPACT_BYTES`).
fn run_store_writer(path: &Path, inbox: &Receiver<StoreJob>, trigger: &AtomicU64) {
    let mut limit = COMPACT_BYTES;
    for job in inbox {
        match job {
            StoreJob::Append(line) => {
                let Ok(size) = append(path, &line) else {
                    // Once per process: a full or read-only disk must not flood stderr with one line per use.
                    static REPORTED: std::sync::atomic::AtomicBool =
                        std::sync::atomic::AtomicBool::new(false);
                    if !REPORTED.swap(true, Ordering::Relaxed) {
                        eprintln!(
                            "terminal history: cannot append to {}; uses are dropped",
                            path.display()
                        );
                    }
                    continue;
                };
                if size > limit && compact(path).is_ok() {
                    let after = fs::metadata(path).map_or(COMPACT_BYTES, |meta| meta.len());
                    limit = (after * 2).max(COMPACT_BYTES);
                    trigger.store(limit, Ordering::Relaxed);
                }
            }
            StoreJob::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// The global "most used" command store as seen by this window.
pub struct History {
    path: Option<PathBuf>,
    trie: Trie,
    /// Bytes of the store already applied to `trie`.
    offset: u64,
    /// Device and inode of the file the offset refers to; a new inode (compaction) means a full reload.
    file: Option<(u64, u64)>,
    /// First bytes of the file as last read. Inode numbers are reused, so a replaced file is also caught by content.
    head: Vec<u8>,
    seq: u64,
    checked: Option<Instant>,
    /// Reused tail buffer: a per-second refresh must not allocate.
    read_buf: Vec<u8>,
    /// Present exactly when `path` is set. Writes go through it; `record` only enqueues.
    writer: Option<StoreWriter>,
}

impl History {
    /// Opens the store and builds its suggestions now. When it does not exist yet, it is created from the shell
    /// history files.
    #[must_use]
    pub fn open(path: Option<PathBuf>, seeds: &[PathBuf]) -> Self {
        Self::open_with(path, seeds, true)
    }

    /// Opens the store for a window: the secret purge and the store setup run now, but the suggestions are built
    /// on the first `refresh` or `paste`, so the window's first frame does not read the store a second time.
    #[must_use]
    pub fn open_default() -> Self {
        let (path, seeds) = default_locations();
        Self::open_with(path, &seeds, false)
    }

    /// `load_now` builds the suggestions before returning; otherwise they wait for the first `sync` (`refresh`).
    fn open_with(path: Option<PathBuf>, seeds: &[PathBuf], load_now: bool) -> Self {
        if let Some(path) = &path {
            if path.exists() {
                // Stores written before 0600 was enforced are tightened here; the file may hold old typed commands.
                let _ = restrict_existing(path);
                let _ = purge_filtered(path);
            } else {
                let body = compact_lines(
                    &seeds
                        .iter()
                        .map(|seed| shell_history_lines(seed))
                        .collect::<String>(),
                );
                let _ = flamewm_api::safe_config::atomic_write_private(path, &body);
            }
        }
        let writer = path.clone().map(StoreWriter::spawn);
        let mut history = Self {
            path,
            trie: Trie::default(),
            offset: 0,
            file: None,
            head: Vec::new(),
            seq: 0,
            checked: None,
            read_buf: Vec::new(),
            writer,
        };
        if load_now {
            let _ = history.sync();
        }
        history
    }

    /// The best suffix that completes `prefix` from the store. Empty or absent when nothing extends it.
    #[must_use]
    pub fn suggest(&self, prefix: &str) -> Option<&str> {
        self.trie
            .best_extension(prefix)
            .and_then(|command| command.strip_prefix(prefix))
            .filter(|suffix| !suffix.is_empty())
    }

    /// Picks up other windows' new lines, at most once a second. Called on key presses, never per frame. The first
    /// call after a deferred open applies up to `SYNC_READ_BYTES` of the store; later calls apply the rest a
    /// chunk at a time.
    pub fn refresh(&mut self) {
        if self.checked.is_none_or(|at| at.elapsed() >= REFRESH_EVERY) {
            let _ = self.sync();
        }
    }

    /// Applies the store lines past `offset`. A complete line only: a partly written last line waits for the next sync.
    pub fn sync(&mut self) -> io::Result<()> {
        self.checked = Some(Instant::now());
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let meta = file.metadata()?;
        let ident = (meta.dev(), meta.ino());
        let same = self.file == Some(ident)
            && meta.len() >= self.offset
            && self.head_matches(&mut file)?;
        if !same {
            self.trie = Trie::default();
            self.offset = 0;
            self.seq = 0;
            self.head.clear();
            self.file = Some(ident);
        }
        if meta.len() == self.offset {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut bytes = std::mem::take(&mut self.read_buf);
        Read::by_ref(&mut file)
            .take(SYNC_READ_BYTES)
            .read_to_end(&mut bytes)?;
        if self.head.is_empty() {
            self.head = bytes[..bytes.len().min(HEAD_BYTES)].to_vec();
        }
        let Some(end) = bytes.iter().rposition(|&b| b == b'\n') else {
            // A full chunk without a newline is a malformed over-long line (well past
            // `MAX_COMMAND_BYTES`): skip it so a refresh always makes progress. A shorter read is a
            // partial last line and waits for its newline.
            if bytes.len() as u64 == SYNC_READ_BYTES {
                self.offset += bytes.len() as u64;
            }
            bytes.clear();
            self.read_buf = bytes;
            return Ok(());
        };
        for line in bytes[..end].split(|&b| b == b'\n') {
            self.apply(&String::from_utf8_lossy(line));
        }
        self.offset += end as u64 + 1;
        bytes.clear();
        self.read_buf = bytes;
        Ok(())
    }

    fn head_matches(&self, file: &mut File) -> io::Result<bool> {
        if self.head.is_empty() {
            return Ok(true);
        }
        file.seek(SeekFrom::Start(0))?;
        let mut head = [0_u8; HEAD_BYTES];
        let head = &mut head[..self.head.len()];
        Ok(file.read_exact(&mut *head).is_ok() && &*head == self.head.as_slice())
    }

    fn apply(&mut self, line: &str) {
        let Some((count, escaped)) = line.split_once('\t') else {
            return;
        };
        let Ok(uses) = count.parse::<u64>() else {
            return;
        };
        let command = unescape(escaped);
        if uses == 0 || !admissible(&command) {
            return;
        }
        self.seq += 1;
        self.trie.add(&command, uses, self.seq);
    }

    /// Counts one use of `command` in the store. Filtered commands are not stored. Only enqueues the line for the
    /// store writer, so the UI thread never waits on the lock; this window sees the use at its next `refresh`.
    /// The window's own line is visible once the writer has landed it and the next sync runs; `refresh` runs
    /// that sync at most once a second (`REFRESH_EVERY`), so it can take up to 1 s after the writer lands.
    /// Errs only when the writer thread is gone.
    pub fn record(&mut self, command: &str) -> io::Result<()> {
        if !admissible(command) {
            return Ok(());
        }
        let mut line = String::with_capacity(command.len() + 4);
        line.push_str("1\t");
        escape_into(&mut line, command);
        line.push('\n');
        let Some(writer) = self.writer.as_ref() else {
            return Ok(());
        };
        let Some(jobs) = writer.jobs.as_ref() else {
            return Ok(());
        };
        jobs.send(StoreJob::Append(line))
            .map_err(|_| io::Error::other("terminal history writer stopped"))
    }

    /// Waits until every queued store write has landed, then applies the store to this window. Tests and
    /// shutdown use it; key handling never does.
    pub fn flush(&mut self) -> io::Result<()> {
        if let Some(jobs) = self.writer.as_ref().and_then(|writer| writer.jobs.as_ref()) {
            let (done, wait) = mpsc::sync_channel(1);
            if jobs.send(StoreJob::Flush(done)).is_ok() {
                let _ = wait.recv();
            }
        }
        self.sync()
    }

    #[must_use]
    pub fn uses(&self, command: &str) -> Option<u64> {
        self.trie.uses(command)
    }
}

/// The line the user is typing, as the child sees it. It is `known` only while every key since the last Enter or
/// Ctrl+C was one this model follows exactly; anything else (history recall, completion, word kills) makes it unknown
/// until the next line starts.
#[derive(Debug)]
pub struct LineInput {
    /// One buffer for the whole line, so reading it costs no allocation and each key edits it in place.
    text: String,
    /// Byte offset into `text`, always on a character boundary.
    cursor: usize,
    known: bool,
}

impl Default for LineInput {
    fn default() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            known: true,
        }
    }
}

fn printable(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(char::is_control)
}

impl LineInput {
    #[must_use]
    pub fn text(&self) -> String {
        self.text.clone()
    }

    /// The line as borrowed text, for checks that run per frame and must not allocate.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// True when a suggestion may be drawn: the line is exact and the cursor sits at its end.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.known && !self.text.is_empty() && self.cursor == self.text.len()
    }

    /// Text inserted by the terminal itself (an accepted suggestion), by a key or by a paste.
    pub fn insert_str(&mut self, text: &str) {
        // A line past the command cap is never recorded or suggested, so an insert that would grow the tracked
        // copy past it only marks the line unknown instead, for keys, pastes and accepted suffixes alike.
        if self.text.len().saturating_add(text.len()) > MAX_COMMAND_BYTES {
            self.unknown();
            return;
        }
        let at = self.boundary(self.cursor);
        self.text.insert_str(at, text);
        self.cursor = at + text.len();
    }

    pub fn paste(&mut self, text: &str) {
        if printable(text) {
            self.insert_str(text);
        } else {
            self.unknown();
        }
    }

    /// Applies one key press sent to the child. Returns the line on Enter when the line was exact.
    pub fn key(&mut self, name: &str, mods: Mods, text: Option<&str>) -> Option<String> {
        if mods.alt || (mods.shift && text.is_none()) {
            self.unknown();
            return None;
        }
        if mods.ctrl {
            match name {
                "a" => self.cursor = 0,
                "e" => self.cursor = self.text.len(),
                "b" => self.left(),
                "f" => self.right(),
                "h" => self.backspace(),
                "u" => {
                    let at = self.boundary(self.cursor);
                    self.text.drain(..at);
                    self.cursor = 0;
                }
                "k" => self.text.truncate(self.boundary(self.cursor)),
                "c" => self.clear(),
                "l" => {}
                _ => self.unknown(),
            }
            return None;
        }
        match name {
            "return" | "enter" | "kp_enter" => {
                let submitted = (self.known && !self.text.is_empty()).then(|| self.text.clone());
                self.clear();
                return submitted;
            }
            "backspace" => self.backspace(),
            "delete" => {
                let at = self.boundary(self.cursor);
                if at < self.text.len() {
                    self.text.remove(at);
                } else {
                    self.unknown();
                }
            }
            "left" => self.left(),
            "right" => self.right(),
            "home" => self.cursor = 0,
            "end" => self.cursor = self.text.len(),
            _ => match text.filter(|t| printable(t)) {
                Some(text) => self.insert_str(text),
                None => self.unknown(),
            },
        }
        None
    }

    /// Clamps an offset to the text and down to the nearest character boundary, so it never panics.
    fn boundary(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// Moves the cursor one character left, staying on a character boundary.
    fn left(&mut self) {
        let end = self.boundary(self.cursor);
        self.cursor = self.text[..end]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
    }

    /// Moves the cursor one character right, staying on a character boundary.
    fn right(&mut self) {
        let start = self.boundary(self.cursor);
        self.cursor = self.text[start..]
            .chars()
            .next()
            .map_or(start, |c| start + c.len_utf8());
    }

    fn backspace(&mut self) {
        if self.boundary(self.cursor) > 0 {
            self.left();
            self.text.remove(self.cursor);
        } else {
            self.unknown();
        }
    }

    fn unknown(&mut self) {
        self.known = false;
    }

    /// Marks the line as not to be recorded or suggested until the next Enter or Ctrl+C. Used for keys sent while the
    /// shell is not at its prompt.
    pub fn taint(&mut self) {
        self.unknown();
    }

    fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.known = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn escape(text: &str) -> String {
        let mut out = String::new();
        escape_into(&mut out, text);
        out
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from("/tmp").join(format!(
            "flamewm-suggest-{name}-{}-{}",
            std::process::id(),
            nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn nanos() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    }

    fn ctrl() -> Mods {
        Mods {
            ctrl: true,
            ..Mods::default()
        }
    }

    #[test]
    fn cursor_moves_by_whole_multibyte_characters() {
        let mut line = LineInput::default();
        type_text(&mut line, "é日a"); // 2 + 3 + 1 bytes
        assert_eq!(line.cursor, 6);
        line.key("left", Mods::default(), None);
        assert_eq!(line.cursor, 5);
        line.key("left", Mods::default(), None);
        assert_eq!(line.cursor, 2);
        line.key("left", Mods::default(), None);
        assert_eq!(line.cursor, 0);
        line.key("left", Mods::default(), None);
        assert_eq!(line.cursor, 0);
        line.key("right", Mods::default(), None);
        assert_eq!(line.cursor, 2);
        line.key("right", Mods::default(), None);
        assert_eq!(line.cursor, 5);
        // Offsets inside a character or past the end are clamped, not panicking.
        line.cursor = 3;
        line.key("left", Mods::default(), None);
        assert_eq!(line.cursor, 0);
        line.cursor = 4;
        line.key("right", Mods::default(), None);
        assert_eq!(line.cursor, 5);
        line.cursor = 99;
        line.key("right", Mods::default(), None);
        assert_eq!(line.cursor, 6);
        line.cursor = 99;
        line.key("left", Mods::default(), None);
        assert_eq!(line.cursor, 5);
        assert_eq!(line.text(), "é日a");
    }

    fn type_text(line: &mut LineInput, text: &str) {
        for c in text.chars() {
            let s = c.to_string();
            assert_eq!(line.key(&s, Mods::default(), Some(&s)), None);
        }
    }

    #[test]
    fn trie_suggests_the_most_used_extension() {
        let mut trie = Trie::default();
        trie.add("git commit -m \"test\"", 1, 1);
        trie.add("git status", 3, 2);
        trie.add("git stash", 3, 3);
        // Equal uses: the more recent wins (seq 3 over seq 2).
        assert_eq!(trie.best_extension("g"), Some("git stash"));
        trie.add("git commit -m \"test\"", 5, 4);
        assert_eq!(trie.best_extension("g"), Some("git commit -m \"test\""));
        assert_eq!(trie.best_extension("git s"), Some("git stash"));
        assert_eq!(trie.best_extension("x"), None);
    }

    #[test]
    fn trie_saturates_huge_use_counts_instead_of_overflowing() {
        let mut trie = Trie::default();
        trie.add("make", u64::MAX, 1);
        trie.add("make", 5, 2);
        assert_eq!(trie.uses("make"), Some(u64::MAX));
    }

    #[test]
    fn trie_never_suggests_the_prefix_itself() {
        let mut trie = Trie::default();
        trie.add("ls", 10, 1);
        assert_eq!(
            trie.best_extension("ls"),
            None,
            "an exact match is not an extension"
        );
        trie.add("ls -la", 1, 2);
        assert_eq!(trie.best_extension("ls"), Some("ls -la"));
    }

    /// Past the cap the trie keeps the highest-ranked commands and still answers for them.
    #[test]
    fn trie_is_bounded_and_keeps_the_most_used_commands() {
        let mut trie = Trie::default();
        trie.add("git status", 500, 1);
        for i in 0..(2 * MAX_COMMANDS + 10) {
            trie.add(&format!("cmd{i:05}"), 1, 2 + i as u64);
        }
        assert!(
            trie.commands.len() <= 2 * MAX_COMMANDS,
            "{} commands kept",
            trie.commands.len()
        );
        assert_eq!(trie.best_extension("git"), Some("git status"));
        assert_eq!(trie.uses("git status"), Some(500));
    }

    #[test]
    fn trie_ranking_follows_later_growth_of_a_lower_command() {
        let mut trie = Trie::default();
        trie.add("cargo build", 4, 1);
        trie.add("cargo test", 2, 2);
        assert_eq!(trie.best_extension("cargo "), Some("cargo build"));
        trie.add("cargo test", 3, 3);
        assert_eq!(
            trie.best_extension("cargo "),
            Some("cargo test"),
            "5 uses beat 4"
        );
        assert_eq!(trie.uses("cargo test"), Some(5));
    }

    #[test]
    fn prefix_matching_is_by_character() {
        let mut trie = Trie::default();
        trie.add("echo héllo", 1, 1);
        assert_eq!(trie.best_extension("echo h"), Some("echo héllo"));
        assert_eq!(trie.best_extension("echo é"), None);
    }

    #[test]
    fn admissible_filters_secrets_and_leading_space() {
        assert!(admissible("git commit -m \"test\""));
        assert!(
            !admissible(" git status"),
            "space-prefixed commands are private"
        );
        assert!(!admissible("   "));
        assert!(!admissible("mysql -p password=hunter2"));
        assert!(!admissible("curl -H X TOKEN=abc"));
        assert!(!admissible("curl -H 'Authorization: Bearer x'"));
        assert!(!admissible("line one\nline two"));
        assert!(!admissible(&"x".repeat(MAX_COMMAND_BYTES + 1)));
    }

    #[test]
    fn escaping_round_trips() {
        for text in ["a\\b", "tab\there", "back\\n literal", "plain"] {
            assert_eq!(unescape(&escape(text)), text);
        }
        assert_eq!(escape("a\nb"), "a\\nb");
    }

    #[test]
    fn compact_sums_counts_and_keeps_last_use_order() {
        let text =
            "1\tgit status\n1\tgit commit\n2\tgit status\n1\tgit commit\n0\tbroken\nnot a line\n";
        // `git status` last used at line 2, `git commit` at line 3: status is older, so it comes first.
        assert_eq!(compact_lines(text), "3\tgit status\n2\tgit commit\n");
    }

    #[test]
    fn store_merges_uses_from_two_windows() {
        let dir = tmp_dir("merge");
        let path = dir.join("terminal-history");
        let mut first = History::open(Some(path.clone()), &[]);
        let mut second = History::open(Some(path.clone()), &[]);
        first.record("git status").unwrap();
        first.record("git status").unwrap();
        second.record("git commit -m x").unwrap();
        second.record("git commit -m x").unwrap();
        second.record("git commit -m x").unwrap();
        second.flush().unwrap();
        first.flush().unwrap();
        // `second.flush()` waits only for second's own writer, so first's queued lines may land
        // after it. This sync, after `first.flush()`, applies the whole store to `second`.
        second.sync().unwrap();
        assert_eq!(first.uses("git status"), Some(2));
        assert_eq!(first.uses("git commit -m x"), Some(3));
        assert_eq!(second.uses("git status"), Some(2));
        assert_eq!(first.suggest("git c"), Some("ommit -m x"));
        assert_eq!(second.suggest("git s"), Some("tatus"));
        // A late window reads the whole file.
        let late = History::open(Some(path), &[]);
        assert_eq!(late.uses("git commit -m x"), Some(3));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn credential_bearing_commands_are_never_admissible() {
        for secret in [
            "export GITHUB_TOKEN=abc123",
            "API_KEY=xyz npm run deploy",
            "mysql -psecret123 -u root",
            "mysql --password=hunter2",
            "mysql --password hunter2",
            "curl -u alice:hunter2 https://x.example",
            "git clone https://alice:hunter2@git.example/repo.git",
            "sudo -S apt update",
            "sudo -kS whoami",
            "echo hi | passwd alice",
            "aws configure set aws_secret_access_key abc",
            "Authorization: Bearer abc",
        ] {
            assert!(!admissible(secret), "must be filtered: {secret}");
        }
        for plain in [
            "ls -la",
            "git status",
            "sudo apt update",
            "cargo test -p flamewm-terminal",
            "ssh host",
            "cd /tmp",
        ] {
            assert!(admissible(plain), "must be kept: {plain}");
        }
    }

    #[test]
    fn port_flags_are_kept_but_passwords_stay_filtered() {
        for plain in [
            "ssh -p2222 host",
            "scp -P2222 a host:b",
            "docker run -p8080:80 nginx",
            "psql -p5432 -h db",
        ] {
            assert!(admissible(plain), "must be kept: {plain}");
        }
        for secret in [
            "ssh -pSECRET host",
            "ssh -p2222 host && mysql -p123456",
            "mysql -p123456",
            "7z x -p1234 a.7z",
            "docker run -p8080:80 -e PASS=x nginx",
        ] {
            assert!(!admissible(secret), "must be filtered: {secret}");
        }
    }

    #[test]
    fn typed_line_past_the_command_cap_is_unknown() {
        let mut line = LineInput::default();
        line.paste(&"x".repeat(MAX_COMMAND_BYTES));
        assert!(line.is_ready());
        type_text(&mut line, "y");
        assert!(!line.is_ready());
        assert_eq!(line.key("return", Mods::default(), Some("\r")), None);
    }

    #[test]
    fn stored_secrets_are_removed_when_the_store_loads() {
        let dir = tmp_dir("purge");
        let path = dir.join("terminal-history");
        fs::write(
            &path,
            "2\tls\n1\texport TOKEN=abc\n1\tcurl https://a:b@host/x\n3\tgit status\n",
        )
        .unwrap();
        let history = History::open(Some(path.clone()), &[]);
        assert_eq!(history.uses("ls"), Some(2));
        assert_eq!(history.uses("export TOKEN=abc"), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), "2\tls\n3\tgit status\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn oversized_store_keeps_newest_entries_and_preserves_the_whole_file() {
        let dir = tmp_dir("oversized-store");
        let path = dir.join("terminal-history");
        let filler_lines = MAX_STORE_BYTES as usize / 9 + 10_000;
        let filler = "1\tfiller\n".repeat(filler_lines);
        let body = format!("1\toldest\n{filler}5\tnewest\n");
        fs::write(&path, &body).unwrap();

        let history = History::open(Some(path.clone()), &[]);
        assert_eq!(history.uses("newest"), Some(5), "newest entry is kept");
        let kept = history.uses("filler").expect("filler kept");
        assert!(
            kept > 0 && kept < filler_lines as u64,
            "kept {kept} of {filler_lines} uses: newest budget only"
        );
        assert_eq!(
            history.uses("oldest"),
            None,
            "bytes past the budget are not read"
        );
        assert!(
            fs::metadata(&path).unwrap().len() < body.len() as u64,
            "the live store is bounded"
        );

        let copy = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"))
            .expect("original preserved beside the store");
        assert_eq!(
            fs::metadata(copy.path()).unwrap().len(),
            body.len() as u64,
            "the full original bytes are preserved"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sync_reads_a_large_tail_in_bounded_chunks() {
        let dir = tmp_dir("sync-chunks");
        let path = dir.join("terminal-history");
        let lines: usize = 200_000;
        let body = "1\tmake\n".repeat(lines);
        let len = body.len() as u64;
        assert!(
            len > SYNC_READ_BYTES,
            "the test needs an unread tail larger than one chunk"
        );
        fs::write(&path, body).unwrap();

        let mut history = History::open(Some(path.clone()), &[]);
        let first = history.uses("make").expect("first chunk loaded");
        assert!(
            first > 0 && first < lines as u64,
            "one sync must not read the whole tail: got {first}"
        );
        for _ in 0..(len / SYNC_READ_BYTES + 2) {
            history.sync().unwrap();
        }
        assert_eq!(history.uses("make"), Some(lines as u64));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn filtered_commands_are_not_persisted() {
        let dir = tmp_dir("filter");
        let path = dir.join("terminal-history");
        let mut history = History::open(Some(path.clone()), &[]);
        history.record(" export SECRET=1").unwrap();
        history.record("curl -u a password=b").unwrap();
        history.record("ls").unwrap();
        history.flush().unwrap();
        assert_eq!(history.uses("ls"), Some(1));
        assert_eq!(history.uses(" export SECRET=1"), None);
        let body = fs::read_to_string(&path).unwrap();
        assert_eq!(body, "1\tls\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn compaction_keeps_counts_and_other_windows_reload() {
        let dir = tmp_dir("compact");
        let path = dir.join("terminal-history");
        let mut history = History::open(Some(path.clone()), &[]);
        let mut other = History::open(Some(path.clone()), &[]);
        history.record("make").unwrap();
        history.flush().unwrap();
        // Force a compaction by writing past the limit with lines that aggregate to one command.
        let filler = "1\tmake\n".repeat(200_000);
        let mut body = fs::read_to_string(&path).unwrap();
        body.push_str(&filler);
        fs::write(&path, body).unwrap();
        other.sync().unwrap();
        history.record("make").unwrap(); // size is over the limit: the writer compacts
        history.flush().unwrap();
        other.sync().unwrap();
        assert_eq!(history.uses("make"), Some(200_002));
        assert_eq!(other.uses("make"), Some(200_002));
        assert!(
            fs::metadata(&path).unwrap().len() < 100,
            "compacted to one line"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_store_of_distinct_commands_is_not_recompacted_on_every_record() {
        let dir = tmp_dir("distinct");
        let path = dir.join("terminal-history");
        let mut history = History::open(Some(path.clone()), &[]);
        // Distinct commands cannot fold, so compaction leaves the store above COMPACT_BYTES.
        let body: String = (0..40_000)
            .map(|i| format!("1\tcommand-{i:08}-padding-padding-padding\n"))
            .collect();
        fs::write(&path, body).unwrap();
        history.record("ls").unwrap();
        history.flush().unwrap();
        let after = fs::metadata(&path).unwrap().len();
        assert!(
            after > COMPACT_BYTES,
            "still above the limit after folding: {after}"
        );
        let trigger = history
            .writer
            .as_ref()
            .map_or(0, |writer| writer.compact_at.load(Ordering::Relaxed));
        assert!(
            trigger >= after * 2,
            "next compaction waits for the store to double: {trigger}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn first_run_seeds_from_shell_history_read_only() {
        let dir = tmp_dir("seed");
        let zsh = dir.join("zsh_history");
        let bash = dir.join("bash_history");
        fs::write(&zsh, ": 1700000000:0;git status\n: 1700000001:0;git status\n: 1700000002:0;echo hi\n: 1700000003:0; secret password=1\n").unwrap();
        fs::write(&bash, "#1700000010\nls -la\nls -la\n  \\\n  multi\n").unwrap();
        let path = dir.join("store");
        let history = History::open(Some(path.clone()), &[zsh.clone(), bash.clone()]);
        assert_eq!(history.uses("git status"), Some(2));
        assert_eq!(history.uses("echo hi"), Some(1));
        assert_eq!(history.uses("ls -la"), Some(2));
        assert_eq!(history.uses("secret password=1"), None);
        assert_eq!(history.suggest("git s"), Some("tatus"));
        assert_eq!(
            fs::read_to_string(&zsh).unwrap().lines().count(),
            4,
            "history files untouched"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn recreated_store_reloads_from_scratch() {
        let dir = tmp_dir("inode");
        let path = dir.join("terminal-history");
        let mut history = History::open(Some(path.clone()), &[]);
        history.record("old").unwrap();
        history.flush().unwrap();
        assert_eq!(history.uses("old"), Some(1));
        fs::remove_file(&path).unwrap();
        fs::write(&path, "4\tnew\n").unwrap();
        history.sync().unwrap();
        assert_eq!(history.uses("old"), None);
        assert_eq!(history.uses("new"), Some(4));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn partial_last_line_waits_for_its_newline() {
        let dir = tmp_dir("partial");
        let path = dir.join("terminal-history");
        fs::write(&path, "1\tdone\n2\tpart").unwrap();
        let mut history = History::open(Some(path.clone()), &[]);
        assert_eq!(history.uses("part"), None);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"ial\n").unwrap();
        history.sync().unwrap();
        assert_eq!(history.uses("partial"), Some(2));
        fs::remove_dir_all(dir).unwrap();
    }

    /// A line that had a key sent outside the prompt (a password) is never submitted, and the next line is tracked again.
    #[test]
    fn tainted_line_is_never_submitted() {
        let mut line = LineInput::default();
        type_text(&mut line, "hunter2");
        line.taint();
        type_text(&mut line, "x");
        assert_eq!(line.key("return", Mods::default(), None), None);
        assert!(!line.is_ready());
        type_text(&mut line, "ls");
        assert_eq!(
            line.key("return", Mods::default(), None),
            Some("ls".to_owned())
        );
    }

    /// The store file is created owner-only, and a store left group- or world-readable by an older build is tightened.
    #[test]
    fn store_is_owner_only_on_create_and_when_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp_dir("perm");
        let path = dir.join("terminal-history");
        let mut history = History::open(Some(path.clone()), &[]);
        history.record("ls -la").unwrap();
        history.flush().unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "created store");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        drop(history);
        let _reopened = History::open(Some(path.clone()), &[]);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "loose store tightened on open");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn line_tracks_typing_editing_and_enter() {
        let mut line = LineInput::default();
        type_text(&mut line, "git committ");
        assert!(line.is_ready());
        assert_eq!(line.key("backspace", Mods::default(), None), None);
        assert_eq!(line.text(), "git commit");
        assert_eq!(
            line.key("return", Mods::default(), Some("\r")),
            Some("git commit".to_owned())
        );
        assert_eq!(line.text(), "", "Enter starts an empty line");
        assert!(!line.is_ready(), "an empty line has no suggestion");
    }

    #[test]
    fn line_handles_cursor_movement_and_kills() {
        let mut line = LineInput::default();
        type_text(&mut line, "abc");
        line.key("left", Mods::default(), None);
        assert!(
            !line.is_ready(),
            "cursor left of the end hides the suggestion"
        );
        line.key("end", Mods::default(), None);
        assert!(line.is_ready());
        line.key("a", ctrl(), None);
        type_text(&mut line, "x");
        assert_eq!(line.text(), "xabc");
        line.key("e", ctrl(), None);
        line.key("k", ctrl(), None);
        assert_eq!(line.text(), "xabc");
        line.key("u", ctrl(), None);
        assert_eq!(line.text(), "");
        type_text(&mut line, "ls");
        line.key("c", ctrl(), None);
        assert_eq!(line.text(), "", "Ctrl+C discards the line");
        assert!(!line.is_ready(), "an empty line is not ready");
        type_text(&mut line, "l");
        assert!(line.is_ready(), "typing again after Ctrl+C is tracked");
    }

    #[test]
    fn unknown_lines_are_not_recorded_or_suggested() {
        let mut line = LineInput::default();
        type_text(&mut line, "gi");
        line.key("up", Mods::default(), None);
        type_text(&mut line, "t");
        assert!(!line.is_ready(), "history recall makes the line unknown");
        assert_eq!(
            line.key("return", Mods::default(), Some("\r")),
            None,
            "unknown line is not submitted"
        );
        type_text(&mut line, "ls");
        assert_eq!(
            line.key("return", Mods::default(), Some("\r")),
            Some("ls".to_owned()),
            "a new line is known again"
        );
    }

    #[test]
    fn tab_completion_and_ctrl_w_make_the_line_unknown() {
        let mut line = LineInput::default();
        type_text(&mut line, "cd sr");
        line.key("tab", Mods::default(), Some("\t"));
        assert!(!line.is_ready());
        let mut line = LineInput::default();
        type_text(&mut line, "cd src");
        line.key("w", ctrl(), None);
        assert!(!line.is_ready());
    }

    #[test]
    fn paste_inserts_plain_text_and_marks_multiline_unknown() {
        let mut line = LineInput::default();
        line.paste("echo one");
        assert_eq!(line.text(), "echo one");
        assert!(line.is_ready());
        line.paste("two\nthree");
        assert!(!line.is_ready());
    }

    #[test]
    fn accepted_suffix_is_appended_to_the_line() {
        let mut line = LineInput::default();
        type_text(&mut line, "git ");
        line.insert_str("commit");
        assert_eq!(line.text(), "git commit");
        assert!(line.is_ready());
    }

    #[test]
    fn history_suggestion_is_a_suffix_of_the_best_command() {
        let dir = tmp_dir("suffix");
        let path = dir.join("terminal-history");
        fs::write(&path, "1\tgit commit -m \"test\"\n5\tgit status\n").unwrap();
        let history = History::open(Some(path), &[]);
        assert_eq!(history.suggest("g"), Some("it status"));
        assert_eq!(history.suggest("git commit -m \"test\""), None);
        fs::remove_dir_all(dir).unwrap();
    }

    /// A deferred open purges the same secrets as an eager one and builds no suggestions until the first refresh.
    #[test]
    fn deferred_open_purges_then_loads_on_first_refresh() {
        let dir = tmp_dir("deferred-open");
        let path = dir.join("terminal-history");
        fs::write(&path, "2\tls\n1\texport TOKEN=abc\n3\tgit status\n").unwrap();
        let mut history = History::open_with(Some(path.clone()), &[], false);
        assert_eq!(
            history.uses("ls"),
            None,
            "no suggestions before the first refresh"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "2\tls\n3\tgit status\n",
            "secret line purged at open"
        );
        history.refresh();
        assert_eq!(history.uses("ls"), Some(2));
        assert_eq!(history.suggest("g"), Some("it status"));
        fs::remove_dir_all(dir).unwrap();
    }
}
