//! Asynchronous client. Requests are queued to a fixed worker pool (std threads + mpsc); every call
//! returns immediately with a receiver. Listings stream in chunks so the first page can render
//! before the directory is complete.

use crate::Error;
use crate::cache::ListCache;
use crate::cancel::Cancel;
use crate::entry::{Entry, Kind, parse_ls_numeric, parse_ls_stat};
use crate::pool::Pool;
use crate::shell;
use crate::transport::{
    ConnKey, MAX_COLLECTED, Proc, ReadEvent, SshConnector, Transport, WriteFail, classify, collect,
    ensure_private_dir, handshake_bound,
};
use crate::url::Url;
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Workers reserved for transfers. A transfer holds its worker for its whole duration, so they
/// get their own lane: a listing or stat must never queue behind a long copy.
const TRANSFER_WORKERS: usize = 3;
const FIRST_PAGE: usize = 64;
const PAGE: usize = 512;
/// Coalesce transfer progress to one event per this many bytes or this interval.
const PROGRESS_STEP: u64 = 1024 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const COPY_BLOCK: usize = 64 * 1024;
/// Most rows one listing may produce. Rows stream to the UI as they arrive, but the flushed
/// page `Arc`s are retained for the cache; past this bound the listing fails instead of
/// growing without limit.
const MAX_LIST_ENTRIES: usize = 100_000;
/// Cap on retained entry-string bytes (`name` plus `link_target`) accumulated by one streamed
/// listing, mirroring the cache's retained-bytes cap (`MAX_CACHED_BYTES`: 16 MiB; that constant
/// is private to `cache`, so the value is restated here). Entry counts alone do not bound
/// memory: a hostile remote can send few rows with oversized names, so the streaming path --
/// which builds the full page list later handed to the cache -- must fail past this bound
/// instead of growing without limit. Listings under the cap are unchanged; the cache's stricter
/// per-listing entry cap still governs only retention, not live streaming.
const MAX_LIST_BYTES: usize = 16 * 1024 * 1024;
/// Largest symlink-name prefix accepted before the link marker. The prefix holds one
/// NUL-terminated name per directory symlink in the listing, so a legitimate prefix can reach
/// the retained entry-name bytes ([`MAX_LIST_BYTES`]) plus one separator per entry
/// ([`MAX_LIST_ENTRIES`]); a smaller cap declared such listings prefix-less, leaving their
/// symlinks-to-directories unmarked (opening one then downloads instead of navigating). A run
/// longer than this with no marker means the remote did not send the prefix at all, so the
/// bytes are treated as ordinary listing rows.
const MAX_LINK_PREFIX: usize = MAX_LIST_BYTES + MAX_LIST_ENTRIES;

#[derive(Clone, Debug)]
pub struct Config {
    /// ssh binary. Defaults to `ssh` or `$FLAMEWM_RFS_SSH` (tests point this at a shim).
    pub ssh: PathBuf,
    pub keyscan: PathBuf,
    pub keygen: PathBuf,
    pub control_dir: PathBuf,
    pub workers: usize,
    pub cache_ttl: Duration,
    pub connect_timeout_secs: u32,
    /// Abort a remote operation that produces no output/progress for this long.
    pub idle_timeout: Duration,
    /// Re-check a master's liveness after this interval.
    pub verify_after: Duration,
    pub pool_idle: Duration,
}

impl Default for Config {
    fn default() -> Self {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(
            || {
                let uid = crate::transport::current_uid()
                    .map_or_else(|_| "unknown".to_string(), |u| u.to_string());
                std::env::temp_dir().join(format!("flamewm-rfs-{uid}"))
            },
            PathBuf::from,
        );
        Self {
            ssh: std::env::var_os("FLAMEWM_RFS_SSH").map_or_else(|| "ssh".into(), PathBuf::from),
            keyscan: "ssh-keyscan".into(),
            keygen: "ssh-keygen".into(),
            control_dir: runtime.join("flamewm-rfs"),
            workers: 4,
            cache_ttl: Duration::from_secs(2),
            connect_timeout_secs: 10,
            idle_timeout: Duration::from_secs(60),
            verify_after: Duration::from_secs(30),
            pool_idle: Duration::from_secs(300),
        }
    }
}

#[derive(Debug)]
pub enum ListEvent {
    Chunk(Arc<[Entry]>),
    Done { total: usize },
    Failed(Error),
}

#[derive(Debug)]
pub enum TransferEvent {
    Progress { done: u64, total: Option<u64> },
    Done { bytes: u64 },
    Failed(Error),
}

/// Host key offered by the server, to be shown to the user before trusting it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKeyPrompt {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint_sha256: String,
    /// Exact `known_hosts` line to append on acceptance.
    pub known_hosts_line: String,
}

/// One-shot result of a request.
pub struct Reply<T>(Receiver<Result<T, Error>>);

impl<T> Reply<T> {
    /// Blocks until the request finishes (bounded by the idle and connect timeouts, and by the
    /// request's cancel token). Never call this on a UI thread; poll or move it to a worker.
    pub fn wait(self) -> Result<T, Error> {
        self.0
            .recv()
            .unwrap_or(Err(Error::Io("worker stopped".into())))
    }
}

pub(crate) struct Shared {
    transport: Transport,
    pool: Pool<SshConnector>,
    cache: Arc<Mutex<ListCache>>,
    keyscan: PathBuf,
    keygen: PathBuf,
    idle: Duration,
}

type Job = Box<dyn FnOnce(&Shared) + Send>;

/// Spawns `count` workers (at least one) draining one queue, and returns its sender.
fn spawn_workers(shared: &Arc<Shared>, count: usize, label: &str) -> Sender<Job> {
    let (tx, rx) = channel::<Job>();
    let rx = Arc::new(Mutex::new(rx));
    for i in 0..count.max(1) {
        let rx = Arc::clone(&rx);
        let shared = Arc::clone(shared);
        thread::Builder::new()
            .name(format!("{label}-{i}"))
            .spawn(move || {
                loop {
                    // Lock only while receiving; never while running the job.
                    // A poisoned receiver lock still wraps a valid receiver. Recovering it keeps
                    // this worker, and the rest of the pool, serving jobs.
                    let job = {
                        let guard = rx.lock().unwrap_or_else(PoisonError::into_inner);
                        guard.recv()
                    };
                    match job {
                        // A panicking job must not take its worker with it: the pool never
                        // respawns, so the worker would be gone for the rest of the session. The
                        // job's reply sender drops while unwinding, so its caller sees the stop.
                        Ok(job) => {
                            let _ = catch_unwind(AssertUnwindSafe(|| job(&shared)));
                        }
                        Err(_) => break,
                    }
                }
            })
            .expect("spawn flamewm-rfs worker");
    }
    tx
}

/// Cheap handle to the shared worker pool; clones may move to any thread.
#[derive(Clone)]
pub struct RemoteFs {
    /// Listings, stats and other short requests.
    tx: Sender<Job>,
    /// Downloads and uploads, kept off `tx` so they cannot starve short requests.
    xfer: Sender<Job>,
    cache: Arc<Mutex<ListCache>>,
}

impl RemoteFs {
    #[must_use]
    pub fn new(config: Config) -> Self {
        let transport = Transport {
            ssh: config.ssh.clone(),
            control_dir: config.control_dir.clone(),
            connect_timeout_secs: config.connect_timeout_secs,
        };
        let connector = SshConnector {
            transport: transport.clone(),
            idle: config.idle_timeout,
        };
        let cache = Arc::new(Mutex::new(ListCache::new(config.cache_ttl)));
        let shared = Arc::new(Shared {
            transport,
            pool: Pool::new(connector, config.verify_after, config.pool_idle),
            cache: Arc::clone(&cache),
            keyscan: config.keyscan,
            keygen: config.keygen,
            idle: config.idle_timeout,
        });
        let tx = spawn_workers(&shared, config.workers, "flamewm-rfs");
        let xfer = spawn_workers(&shared, TRANSFER_WORKERS, "flamewm-rfs-xfer");
        Self { tx, xfer, cache }
    }

    fn submit<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Shared) -> Result<T, Error> + Send + 'static,
    ) -> Reply<T> {
        let (tx, rx) = channel();
        let _ = self.tx.send(Box::new(move |sh: &Shared| {
            let _ = tx.send(f(sh));
        }));
        Reply(rx)
    }

    /// Stream a directory listing in chunks. Cancel with `cancel`; cached listings return at once.
    #[must_use]
    pub fn list_dir(&self, url: &Url, cancel: &Cancel) -> Receiver<ListEvent> {
        let (tx, rx) = channel();
        let (url, cancel) = (url.clone(), cancel.clone());
        let _ = self.tx.send(Box::new(move |sh: &Shared| {
            list_job(sh, &url, &cancel, &tx);
        }));
        rx
    }

    #[must_use]
    pub fn stat(&self, url: &Url) -> Reply<Entry> {
        self.stat_with_cancel(url, &Cancel::default())
    }

    /// [`Self::stat`] honouring `cancel` in the queue, the connect phase and the remote command,
    /// so abandoning a navigation never leaves a worker pinned on a dead share.
    #[must_use]
    pub fn stat_with_cancel(&self, url: &Url, cancel: &Cancel) -> Reply<Entry> {
        let (url, cancel) = (url.clone(), cancel.clone());
        self.submit(move |sh| stat_entry(sh, &url, &cancel))
    }

    /// Resolve the remote home directory to an absolute URL.
    #[must_use]
    pub fn home(&self, url: &Url) -> Reply<Url> {
        self.home_with_cancel(url, &Cancel::default())
    }

    #[must_use]
    pub fn home_with_cancel(&self, url: &Url, cancel: &Cancel) -> Reply<Url> {
        let (url, cancel) = (url.clone(), cancel.clone());
        self.submit(move |sh| {
            let key = ensure_cancelled(sh, &url, &cancel)?;
            let out =
                sh.transport
                    .run_checked_cancelled(&key, shell::HOME, "~", sh.idle, &cancel)?;
            let home = String::from_utf8_lossy(&out).trim().to_string();
            if !home.starts_with('/') || home.chars().any(char::is_control) {
                return Err(Error::Remote {
                    status: 0,
                    message: "unexpected HOME value".into(),
                });
            }
            let mut resolved = url.clone();
            resolved.path = home;
            Ok(resolved)
        })
    }

    #[must_use]
    pub fn mkdir(&self, url: &Url) -> Reply<()> {
        self.mkdir_with_cancel(url, &Cancel::default())
    }

    #[must_use]
    pub fn mkdir_with_cancel(&self, url: &Url, cancel: &Cancel) -> Reply<()> {
        let (url, cancel) = (url.clone(), cancel.clone());
        self.submit(move |sh| {
            check_mutable(&url)?;
            let path = url.remote_path();
            mutate(sh, &url, &shell::mkdir(&path), &path, &cancel)
        })
    }

    #[must_use]
    pub fn remove(&self, url: &Url, recursive: bool) -> Reply<()> {
        self.remove_with_cancel(url, recursive, &Cancel::default())
    }

    #[must_use]
    pub fn remove_with_cancel(&self, url: &Url, recursive: bool, cancel: &Cancel) -> Reply<()> {
        let (url, cancel) = (url.clone(), cancel.clone());
        self.submit(move |sh| {
            check_mutable(&url)?;
            let path = url.remote_path();
            mutate(sh, &url, &shell::remove(&path, recursive), &path, &cancel)
        })
    }

    #[must_use]
    pub fn rename(&self, from: &Url, to: &Url) -> Reply<()> {
        self.rename_with_cancel(from, to, &Cancel::default())
    }

    #[must_use]
    pub fn rename_with_cancel(&self, from: &Url, to: &Url, cancel: &Cancel) -> Reply<()> {
        let (from, to, cancel) = (from.clone(), to.clone(), cancel.clone());
        self.submit(move |sh| {
            check_mutable(&from)?;
            check_mutable(&to)?;
            if from.user != to.user
                || from.host != to.host
                || from.port_or_default() != to.port_or_default()
                || from.protocol != to.protocol
            {
                return Err(Error::UnsupportedProtocol("cross-host rename"));
            }
            let from_path = from.remote_path();
            let to_path = to.remote_path();
            mutate(
                sh,
                &from,
                &shell::rename(&from_path, &to_path),
                &from_path,
                &cancel,
            )?;
            invalidate_after_mutation(sh, &to);
            Ok(())
        })
    }

    /// Copy a remote file to `local` via a `.flamewm-part` temp file. Never replaces an existing
    /// `local`: a file that appears meanwhile fails with `AlreadyExists`.
    #[must_use]
    pub fn download(&self, url: &Url, local: &Path, cancel: &Cancel) -> Receiver<TransferEvent> {
        let (tx, rx) = channel();
        let (url, local, cancel) = (url.clone(), local.to_path_buf(), cancel.clone());
        let _ = self.xfer.send(Box::new(move |sh: &Shared| {
            let event = match download_job(sh, &url, &local, &cancel, &tx) {
                Ok(bytes) => TransferEvent::Done { bytes },
                Err(e) => TransferEvent::Failed(e),
            };
            let _ = tx.send(event);
        }));
        rx
    }

    /// Copy `local` to the remote path via a temp file and an atomic rename over `url`, replacing an
    /// existing file as uploads always have. The remote temp file is removed on failure or
    /// cancellation, so a broken stream never replaces the old file. A directory at `url` fails with
    /// `AlreadyExists` and is left untouched. The explorer picks a free name first, so it never
    /// replaces by accident.
    #[must_use]
    pub fn upload(&self, local: &Path, url: &Url, cancel: &Cancel) -> Receiver<TransferEvent> {
        self.start_upload(local, url, cancel, true)
    }

    /// Like [`RemoteFs::upload`], but never replaces: if an entry appears at `url` before the
    /// commit, the transfer fails with `AlreadyExists` and that entry is left untouched.
    #[must_use]
    pub fn upload_new(&self, local: &Path, url: &Url, cancel: &Cancel) -> Receiver<TransferEvent> {
        self.start_upload(local, url, cancel, false)
    }

    fn start_upload(
        &self,
        local: &Path,
        url: &Url,
        cancel: &Cancel,
        replace: bool,
    ) -> Receiver<TransferEvent> {
        let (tx, rx) = channel();
        let (local, url, cancel) = (local.to_path_buf(), url.clone(), cancel.clone());
        let _ = self.xfer.send(Box::new(move |sh: &Shared| {
            // Only a completed upload changes the destination listing; a failed or cancelled one
            // leaves it untouched, so skip the cache invalidation (whose generation bump would
            // also discard unrelated in-flight listings).
            let event = match upload_job(sh, &local, &url, &cancel, &tx, replace) {
                Ok(bytes) => {
                    invalidate_after_mutation(sh, &url);
                    TransferEvent::Done { bytes }
                }
                Err(e) => TransferEvent::Failed(e),
            };
            let _ = tx.send(event);
        }));
        rx
    }

    /// Fetch the host's key for a first-time trust decision. Does not modify `known_hosts`.
    #[must_use]
    pub fn probe_host_key(&self, url: &Url) -> Reply<HostKeyPrompt> {
        self.probe_host_key_with_cancel(url, &Cancel::default())
    }

    #[must_use]
    pub fn probe_host_key_with_cancel(&self, url: &Url, cancel: &Cancel) -> Reply<HostKeyPrompt> {
        let (url, cancel) = (url.clone(), cancel.clone());
        self.submit(move |sh| probe_host_key(sh, &url, &cancel))
    }

    /// Append a user-confirmed key to ~/.`ssh/known_hosts`. Refuses to overwrite a different key.
    #[must_use]
    pub fn trust_host_key(&self, prompt: &HostKeyPrompt) -> Reply<()> {
        let prompt = prompt.clone();
        self.submit(move |_| trust_host_key(&prompt))
    }

    /// Synchronous: once this returns, no later call can observe the invalidated listing.
    pub fn invalidate(&self, url: &Url) {
        if let Ok(mut c) = self.cache.lock() {
            invalidate_locked(&mut c, url);
        }
    }
}

/// Cancellation is checked before the pool touches the network, so a job cancelled while queued
/// behind dead-share work exits at once instead of paying for another doomed handshake.
fn ensure_cancelled(sh: &Shared, url: &Url, cancel: &Cancel) -> Result<ConnKey, Error> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if !url.protocol.is_ssh() {
        return Err(Error::UnsupportedProtocol(url.protocol.scheme()));
    }
    let key = url.conn_key();
    sh.pool.ensure_cancelled(&key, cancel)?;
    Ok(key)
}

/// Drop the pool entry on transport-level failure so the next request re-handshakes.
fn on_err<T>(sh: &Shared, key: &ConnKey, r: Result<T, Error>) -> Result<T, Error> {
    if let Err(Error::ConnectionLost(_) | Error::Timeout(_)) = &r {
        sh.pool.drop_key(key);
    }
    r
}

/// After a completed mutation: drops `url` with its whole subtree (a renamed or removed directory
/// leaves no cached descendant listing behind) and its parent listing.
fn invalidate_after_mutation(sh: &Shared, url: &Url) {
    if let Ok(mut c) = sh.cache.lock() {
        c.invalidate_tree(&url.to_string());
        if let Some(p) = url.parent() {
            c.invalidate(&p.to_string());
        }
    }
}

fn invalidate_locked(c: &mut ListCache, url: &Url) {
    c.invalidate(&url.to_string());
    if let Some(p) = url.parent() {
        c.invalidate(&p.to_string());
    }
}

fn check_mutable(url: &Url) -> Result<(), Error> {
    let p = url.remote_path();
    let trimmed = p.trim_end_matches('/');
    if matches!(trimmed, "" | "~" | "." | "..")
        || trimmed.ends_with("/.")
        || trimmed.ends_with("/..")
    {
        return Err(Error::InvalidUrl(
            "refusing to modify root, home or a relative special path".into(),
        ));
    }
    Ok(())
}

fn mutate(sh: &Shared, url: &Url, cmd: &str, path: &str, cancel: &Cancel) -> Result<(), Error> {
    let key = ensure_cancelled(sh, url, cancel)?;
    let r = sh
        .transport
        .run_checked_cancelled(&key, cmd, path, sh.idle, cancel)
        .map(|_| ());
    let r = on_err(sh, &key, r);
    if r.is_ok() {
        invalidate_after_mutation(sh, url);
    }
    r
}

fn stat_entry(sh: &Shared, url: &Url, cancel: &Cancel) -> Result<Entry, Error> {
    let key = ensure_cancelled(sh, url, cancel)?;
    let path = url.remote_path();
    let out = on_err(
        sh,
        &key,
        sh.transport
            .run_checked_cancelled(&key, &shell::stat(&path), &path, sh.idle, cancel),
    )?;
    let text = String::from_utf8_lossy(&out);
    let line = text.lines().next().unwrap_or("");
    let mut e = parse_ls_stat(line).ok_or_else(|| Error::Remote {
        status: 0,
        message: "unparseable stat".into(),
    })?;
    if e.kind == Kind::Symlink {
        // `ls` prints a name or target containing a newline verbatim, so the first line alone
        // truncates the target (and other control bytes are ambiguous at end of line, where
        // `lines()` drops a trailing `\r`). Reject rather than return a silently wrong target,
        // mirroring the HOME guard above; a tab survives because fields split only on spaces.
        // Non-symlinks need no guard: size/mtime/mode precede the name and the name is replaced
        // from the URL below, so a newline in their name cannot corrupt the result.
        if text.lines().count() > 1 || line.chars().any(|c| c.is_control() && c != '\t') {
            return Err(Error::Remote {
                status: 0,
                message: "unparseable stat".into(),
            });
        }
        // The parser splits at the first ` -> `, so a link whose own name contains ` -> ` (spaces
        // in the target are already kept intact) loses that prefix to its target. Recompute the
        // target against the known URL name, which `stat` was asked for; keep the parsed target
        // when the name does not match (e.g. `~` expands to the remote home path in `ls` output).
        let known = url.file_name();
        let raw = match &e.link_target {
            Some(target) => format!("{} -> {}", e.name, target),
            None => e.name.clone(),
        };
        if let Some(rest) = raw.strip_prefix(known) {
            if let Some(target) = rest.strip_prefix(" -> ") {
                e.link_target = Some(target.to_string());
            } else if rest.is_empty() {
                e.link_target = None;
            }
        }
    }
    e.name = url.file_name().to_string();
    Ok(e)
}

fn list_job(sh: &Shared, url: &Url, cancel: &Cancel, tx: &Sender<ListEvent>) {
    if cancel.is_cancelled() {
        let _ = tx.send(ListEvent::Failed(Error::Cancelled));
        return;
    }
    let cache_key = url.to_string();
    // Hold the cache lock across the whole replay: the lookup, the generation that guards it
    // and the page sends must stay atomic, or an invalidation landing in the window between
    // them would still replay the previous generation's pages. The listing channel is
    // unbounded std mpsc (`channel()`), so `send` only enqueues and never waits on the UI;
    // holding the lock across it cannot block on backpressure.
    let mut guard = sh.cache.lock();
    let (hit, generation) = match guard.as_mut() {
        Ok(c) => c.get_for_replay(&cache_key),
        Err(_) => (None, 0),
    };
    if let Some(pages) = hit {
        // Replay the retained page `Arc`s as-is: one refcount bump per page, no `Entry` clones.
        for page in pages.iter() {
            if cancel.is_cancelled() {
                drop(guard);
                let _ = tx.send(ListEvent::Failed(Error::Cancelled));
                return;
            }
            let _ = tx.send(ListEvent::Chunk(Arc::clone(page)));
        }
        drop(guard);
        // A cancel arriving after the final chunk must not complete the listing as success.
        if cancel.is_cancelled() {
            let _ = tx.send(ListEvent::Failed(Error::Cancelled));
            return;
        }
        let total: usize = pages.iter().map(|p| p.len()).sum();
        let _ = tx.send(ListEvent::Done { total });
        return;
    }
    drop(guard);
    match list_stream(sh, url, cancel, tx) {
        Ok(pages) => {
            let total: usize = pages.iter().map(|p| p.len()).sum();
            if let Ok(mut c) = sh.cache.lock() {
                c.put_pages(cache_key, pages, generation);
            }
            // `pages` is complete here (EOF, status 0), so caching it above is safe even when
            // cancelled; but a cancel arriving after the final chunk must still be reported
            // as `Failed(Cancelled)`, not as a successful `Done`.
            if cancel.is_cancelled() {
                let _ = tx.send(ListEvent::Failed(Error::Cancelled));
            } else {
                let _ = tx.send(ListEvent::Done { total });
            }
        }
        Err(e) => {
            let _ = tx.send(ListEvent::Failed(e));
        }
    }
}

fn list_stream(
    sh: &Shared,
    url: &Url,
    cancel: &Cancel,
    tx: &Sender<ListEvent>,
) -> Result<Vec<Arc<[Entry]>>, Error> {
    let key = ensure_cancelled(sh, url, cancel)?;
    let path = url.remote_path();
    let mut proc = sh
        .transport
        .spawn(&key, &shell::list_with_links(&path), false)?;
    // Flushed pages are retained as `Arc`s for the cache: each page is converted once
    // (`Arc::from`) and then shared between the UI chunk and the cache, never cloned per entry.
    let mut pages: Vec<Arc<[Entry]>> = Vec::new();
    let mut total = 0usize;
    let mut page = Vec::new();
    // Entry-string bytes retained in flushed pages plus the pending `page` (flushing a page
    // moves it into `pages`, so flushing does not lower this count).
    let mut retained_bytes = 0usize;
    let mut carry: Vec<u8> = Vec::new();
    let mut limit = FIRST_PAGE;
    let mut last = Instant::now();
    // Symlink names that point at directories; known once the prefix before the ls rows has arrived.
    let mut links: Option<HashSet<String>> = None;
    // True only when the marker itself arrived; the bound in `split_link_prefix_bounded_from` sets `links` without it.
    let mut marker_seen = false;
    // Bytes of `carry` already scanned for the link marker, so each read scans only new bytes.
    let mut link_scan = 0usize;
    let mut start = 0usize;
    // Bytes of `carry` already known to hold no newline past `start`, so a long unterminated
    // line is scanned once rather than again on every read.
    let mut newline_scan = 0usize;
    loop {
        if cancel.is_cancelled() {
            proc.kill();
            return Err(Error::Cancelled);
        }
        match proc.read() {
            ReadEvent::Data(d) => {
                last = Instant::now();
                carry.extend_from_slice(&d);
                if links.is_none() {
                    if let Some((names, found)) =
                        split_link_prefix_bounded_from(&mut carry, &mut link_scan)
                    {
                        links = Some(names);
                        marker_seen = found;
                    }
                    start = 0;
                    newline_scan = 0;
                }
                let Some(known) = links.as_ref() else {
                    continue;
                };
                while let Some(offset) = carry[newline_scan..].iter().position(|&b| b == b'\n') {
                    let pos = newline_scan + offset;
                    if let Err(e) = ensure_listing_room(total + page.len()) {
                        proc.kill();
                        return Err(e);
                    }
                    if let Some(e) =
                        parse_listing_line(&String::from_utf8_lossy(&carry[start..pos]))
                    {
                        let e = mark_link_dir(e, known);
                        let bytes = entry_bytes(&e);
                        if let Err(e) =
                            ensure_listing_room_bytes(retained_bytes.saturating_add(bytes))
                        {
                            proc.kill();
                            return Err(e);
                        }
                        retained_bytes = retained_bytes.saturating_add(bytes);
                        page.push(e);
                    }
                    start = pos + 1;
                    newline_scan = start;
                    // Check per line: one read may carry many rows, and the first page must stay small.
                    if page.len() >= limit {
                        let chunk: Arc<[Entry]> = Arc::from(std::mem::take(&mut page));
                        total += chunk.len();
                        pages.push(Arc::clone(&chunk));
                        let _ = tx.send(ListEvent::Chunk(chunk));
                        limit = PAGE;
                    }
                }
                // The loop ends with no newline in `carry[newline_scan..]`.
                newline_scan = carry.len();
                if start > 0 {
                    // Compact consumed bytes once per read instead of shifting the buffer per line.
                    carry.drain(..start);
                    start = 0;
                    newline_scan = carry.len();
                }
                // An unterminated line never reaches the parser, so bound the carry itself:
                // past the byte cap it cannot become an accepted entry, only memory growth.
                if carry.len() > MAX_LIST_BYTES {
                    proc.kill();
                    return Err(listing_too_many_bytes());
                }
            }
            ReadEvent::Idle => {
                if last.elapsed() > sh.idle {
                    proc.kill();
                    // Match `on_err`: the killed listing leaves the master unproven, so the retry
                    // must re-handshake instead of multiplexing onto a possibly hung master.
                    sh.pool.drop_key(&key);
                    return Err(Error::Timeout(url.host.clone()));
                }
            }
            ReadEvent::Eof => break,
        }
    }
    // No marker arrived (`marker_seen` is false when the bound gave up without one): the producer
    // emits the marker unconditionally after `find`, so this is a truncated or non-conforming
    // stream. Remember that for the gate after the status check; the tail rows below are still
    // parsed first so a nonzero exit keeps its classified error.
    let known = links.unwrap_or_default();
    // The producer newline-terminates every row, so a non-empty tail without a final
    // newline is a row cut short mid-output: its last segment below must not be
    // completed and cached. Remember it for the gate after the status check.
    let tail_truncated = carry[start..].last().is_some_and(|&b| b != b'\n');
    for line in carry[start..].split(|&b| b == b'\n') {
        if let Err(e) = ensure_listing_room(total + page.len()) {
            proc.kill();
            return Err(e);
        }
        if let Some(e) = parse_listing_line(&String::from_utf8_lossy(line)) {
            let e = mark_link_dir(e, &known);
            let bytes = entry_bytes(&e);
            if let Err(e) = ensure_listing_room_bytes(retained_bytes.saturating_add(bytes)) {
                proc.kill();
                return Err(e);
            }
            retained_bytes = retained_bytes.saturating_add(bytes);
            page.push(e);
        }
    }
    let (status, stderr) = proc.finish();
    if status != 0 {
        let err = classify(status, &stderr, &key, &path);
        if matches!(err, Error::ConnectionLost(_) | Error::Timeout(_)) {
            sh.pool.drop_key(&key);
        }
        return Err(err);
    }
    // Status 0 with no marker seen: the unconditional prefix marker never arrived, so
    // the stream was cut short (or the remote shell produced different output). Fail
    // instead of completing — and caching — a listing that may be truncated or empty.
    if !marker_seen {
        return Err(Error::Remote {
            status: 0,
            message: "directory listing ended before the link-prefix marker".into(),
        });
    }
    // Status 0 with an unterminated tail: the producer always newline-terminates
    // rows, so the final segment is a truncated row (a truncated name, size or time
    // can still parse). Fail instead of completing and caching that wrong entry.
    if tail_truncated {
        return Err(Error::Remote {
            status: 0,
            message: "directory listing ended with an unterminated final row".into(),
        });
    }
    if !page.is_empty() {
        let chunk: Arc<[Entry]> = Arc::from(page);
        pages.push(Arc::clone(&chunk));
        let _ = tx.send(ListEvent::Chunk(chunk));
    }
    Ok(pages)
}

fn parse_listing_line(line: &str) -> Option<Entry> {
    if line.starts_with("total ") {
        return None;
    }
    parse_ls_numeric(line)
}

/// Splits the link prefix off `carry`, declaring it absent once `carry` exceeds
/// [`MAX_LINK_PREFIX`] without a marker: the buffered bytes are then parsed as rows. Without
/// this, a remote that never sends the marker made `carry` grow with the whole listing, and every
/// read rescanned it from the start. Resumes the marker search at `scanned` (one byte earlier,
/// so a marker straddling the previous read is still found) instead of rescanning all of
/// `carry` on every read: total scanning stays linear in the prefix size.
///
/// Returns the names and whether the marker was found. Past the bound without a marker it returns
/// `(empty, false)`, so the caller can tell a real prefix from a give-up.
fn split_link_prefix_bounded_from(
    carry: &mut Vec<u8>,
    scanned: &mut usize,
) -> Option<(HashSet<String>, bool)> {
    let from = scanned.saturating_sub(1).min(carry.len());
    if let Some(names) = split_link_prefix_from(carry, from) {
        return Some((names, true));
    }
    *scanned = carry.len();
    (carry.len() > MAX_LINK_PREFIX).then(|| (HashSet::new(), false))
}

/// Retained entry-string bytes of one entry, saturating on overflow; mirrors the cache's
/// `listing_bytes` accounting (`name` plus `link_target`).
fn entry_bytes(entry: &Entry) -> usize {
    entry
        .name
        .len()
        .saturating_add(entry.link_target.as_ref().map_or(0, String::len))
}

fn listing_too_many_bytes() -> Error {
    Error::Remote {
        status: 0,
        message: format!("directory listing exceeds {MAX_LIST_BYTES} bytes of entry names"),
    }
}

/// Refuses one more row once a listing holds [`MAX_LIST_ENTRIES`] rows.
fn ensure_listing_room(count: usize) -> Result<(), Error> {
    if count >= MAX_LIST_ENTRIES {
        return Err(Error::Remote {
            status: 0,
            message: format!("directory has more than {MAX_LIST_ENTRIES} entries"),
        });
    }
    Ok(())
}

/// Refuses one more entry once a listing retains more than [`MAX_LIST_BYTES`] entry-string
/// bytes.
fn ensure_listing_room_bytes(bytes: usize) -> Result<(), Error> {
    if bytes > MAX_LIST_BYTES {
        return Err(listing_too_many_bytes());
    }
    Ok(())
}

/// Splits the link prefix off `carry` (names up to [`shell::LINK_MARK`] followed by a newline).
/// Returns `None` while the marker has not arrived; `carry` is untouched then. Only searches for
/// the marker at or after `from`.
fn split_link_prefix_from(carry: &mut Vec<u8>, from: usize) -> Option<HashSet<String>> {
    let mark = [shell::LINK_MARK.as_bytes()[0], b'\n'];
    let pos = from + carry[from..].windows(2).position(|w| w == mark)?;
    let names = carry[..pos]
        .split(|&b| b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect();
    carry.drain(..pos + 2);
    Some(names)
}

/// A symlink whose target is a directory lists as a directory, so the explorer opens it.
fn mark_link_dir(mut entry: Entry, dir_links: &HashSet<String>) -> Entry {
    if entry.kind == Kind::Symlink && dir_links.contains(&entry.name) {
        entry.kind = Kind::Dir;
    }
    entry
}

fn download_job(
    sh: &Shared,
    url: &Url,
    local: &Path,
    cancel: &Cancel,
    tx: &Sender<TransferEvent>,
) -> Result<u64, Error> {
    // `..` or a bare root has no file name to publish under; refuse before any network work.
    if local.file_name().is_none() {
        return Err(Error::Io("destination has no file name".into()));
    }
    let key = ensure_cancelled(sh, url, cancel)?;
    // Held for the whole download, including the size probe, so idle eviction cannot close the
    // master under the `cat` stream.
    let _lease = sh.pool.hold(&key);
    let path = url.remote_path();
    // A symlink's `ls` size is its target-path byte length, but `cat` streams the target's
    // contents, so that size would corrupt progress (>100% or stuck below it). Report an
    // indeterminate total for symlinks, as for a failed stat.
    // A cancel arriving during the size probe stops the transfer before it starts; any other
    // stat failure only makes the total indeterminate.
    let total = match stat_entry(sh, url, cancel) {
        Ok(e) => (e.kind != Kind::Symlink).then_some(e.size),
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(_) => None,
    };
    let (part, mut file) = create_part_file(local)?;
    let mut proc = match sh.transport.spawn(&key, &shell::cat(&path), false) {
        Ok(proc) => proc,
        Err(e) => {
            // The part file already exists; a failed spawn must not leave it behind.
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    };
    let mut done = 0u64;
    let mut last = Instant::now();
    let mut last_sent = 0u64;
    let mut last_tick = Instant::now();
    let result = (|| -> Result<(), Error> {
        loop {
            if cancel.is_cancelled() {
                proc.kill();
                return Err(Error::Cancelled);
            }
            match proc.read() {
                ReadEvent::Data(d) => {
                    last = Instant::now();
                    file.write_all(&d)?;
                    done += d.len() as u64;
                    if done - last_sent >= PROGRESS_STEP || last_tick.elapsed() >= PROGRESS_INTERVAL
                    {
                        last_sent = done;
                        last_tick = Instant::now();
                        let _ = tx.send(TransferEvent::Progress { done, total });
                    }
                }
                ReadEvent::Idle => {
                    if last.elapsed() > sh.idle {
                        proc.kill();
                        // Match `on_err`: a stalled transfer killed its ssh child, so the master
                        // is stale and the UI's retry must re-handshake instead of reusing it.
                        sh.pool.drop_key(&key);
                        return Err(Error::Timeout(url.host.clone()));
                    }
                }
                ReadEvent::Eof => break,
            }
        }
        let (status, stderr) = proc.finish();
        if status != 0 {
            return Err(classify(status, &stderr, &key, &path));
        }
        file.flush()?;
        if done > last_sent {
            let _ = tx.send(TransferEvent::Progress { done, total });
        }
        Ok(())
    })();
    drop(file);
    match result {
        Ok(()) => {
            // The part file was created with the default mode; a download over an existing file
            // must not widen it (a 0600 file would come back 0644).
            if let Ok(existing) = std::fs::metadata(local) {
                let _ = std::fs::set_permissions(&part, existing.permissions());
            }
            if let Err(e) = publish_no_replace(&part, local) {
                let _ = std::fs::remove_file(&part);
                return Err(if e.kind() == std::io::ErrorKind::AlreadyExists {
                    Error::AlreadyExists(local.display().to_string())
                } else {
                    e.into()
                });
            }
            Ok(done)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

/// Move `part` to `target` without replacing anything: a file that appeared after the caller's
/// `destination_for` check fails with `AlreadyExists` instead of being overwritten. `hard_link`
/// is atomic and fails on an existing entry (including a dangling symlink) and does not follow it.
/// Filesystems without hard links claim `target` with `create_new` (`O_EXCL`, which refuses any
/// existing name, symlink included), then rename over only that empty placeholder.
fn publish_no_replace(part: &Path, target: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(part, target) {
        Ok(()) => {
            let _ = std::fs::remove_file(part);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(already_exists(target)),
        Err(_) => {
            if let Err(e) = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(target)
            {
                return Err(if e.kind() == std::io::ErrorKind::AlreadyExists {
                    already_exists(target)
                } else {
                    e
                });
            }
            std::fs::rename(part, target).inspect_err(|_| {
                let _ = std::fs::remove_file(target);
            })
        }
    }
}

fn already_exists(target: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("destination already exists: {}", target.display()),
    )
}

/// Creates the exclusive part file beside `local`: `<name>.flamewm-part`, or the first free
/// `<name>.flamewm-part-<n>` when that name is taken. `create_new` refuses any existing entry,
/// symlinks included, so the write never follows a link out of the destination directory. Nothing
/// that already exists is removed or opened: a file the user keeps under a part-like name survives.
fn create_part_file(local: &Path) -> std::io::Result<(PathBuf, File)> {
    const PART_NAME_ATTEMPTS: u32 = 100;
    let Some(file_name) = local.file_name() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "destination has no file name",
        ));
    };
    for attempt in 0..PART_NAME_ATTEMPTS {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!("-{attempt}")
        };
        let mut name = file_name.to_os_string();
        name.push(format!(".flamewm-part{suffix}"));
        let part = local.with_file_name(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
        {
            Ok(file) => return Ok((part, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(already_exists(local))
}

fn upload_job(
    sh: &Shared,
    local: &Path,
    url: &Url,
    cancel: &Cancel,
    tx: &Sender<TransferEvent>,
    replace: bool,
) -> Result<u64, Error> {
    let key = ensure_cancelled(sh, url, cancel)?;
    // Held for the whole upload so idle eviction cannot close the master under the stream.
    let _lease = sh.pool.hold(&key);
    let dst = url.remote_path();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    // The temp must stay in `dst`'s directory so `path_arg` expands it the same way. For `dst == "~"`
    // there is no trailing component to hang the suffix on: `~.flamewm-part-...` would be quoted
    // literally instead of expanding HOME, so put the hidden temp inside `$HOME` itself.
    let part = format!("flamewm-part-{}-{nanos:x}", std::process::id());
    let tmp = if dst == "~" {
        format!("~/.{part}")
    } else {
        format!("{dst}.{part}")
    };
    let total = std::fs::metadata(local)?.len();
    let mut src = File::open(local)?;
    let mut proc = sh.transport.spawn(&key, &shell::stream_to(&tmp), true)?;
    let mut buf = vec![0u8; COPY_BLOCK];
    let mut done = 0u64;
    let mut write_failed = false;
    let mut last_sent = 0u64;
    let mut last_tick = Instant::now();
    let mut result = (|| -> Result<(), Error> {
        loop {
            if cancel.is_cancelled() {
                proc.kill();
                return Err(Error::Cancelled);
            }
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            match proc.write_chunk(&buf[..n], cancel, sh.idle) {
                Ok(()) => {}
                Err(WriteFail::Broken) => {
                    // Remote side closed early; its exit status below carries the real reason.
                    write_failed = true;
                    break;
                }
                Err(WriteFail::Cancelled) => {
                    proc.kill();
                    return Err(Error::Cancelled);
                }
                Err(WriteFail::Stalled) => {
                    // The remote stopped reading: the master is suspect, so drop it like `on_err`.
                    proc.kill();
                    sh.pool.drop_key(&key);
                    return Err(Error::Timeout(url.host.clone()));
                }
            }
            done += n as u64;
            if done - last_sent >= PROGRESS_STEP || last_tick.elapsed() >= PROGRESS_INTERVAL {
                last_sent = done;
                last_tick = Instant::now();
                let _ = tx.send(TransferEvent::Progress {
                    done,
                    total: Some(total),
                });
            }
        }
        Ok(())
    })();
    // A cancel that lands after the last chunk must never reach the commit: kill before closing
    // stdin so `cat` is not handed a clean EOF while a cancel is pending.
    if result.is_ok() && cancel.is_cancelled() {
        proc.kill();
        result = Err(Error::Cancelled);
    }
    proc.close_stdin();
    let (status, stderr) = proc.finish();
    // Best-effort cleanup of the remote temp file; the original destination is untouched.
    let cleanup = || {
        let _ = sh.transport.run(
            &key,
            &shell::remove(&tmp, false),
            sh.idle,
            &Cancel::default(),
        );
    };
    if let Err(e) = result {
        cleanup();
        return Err(e);
    }
    if write_failed || status != 0 {
        cleanup();
        return Err(classify(status, &stderr, &key, &dst));
    }
    // Last check before the move. Once `mv` is issued it cannot be retracted, so the commit runs
    // uncancelled: a complete file at `dst` is the correct outcome even if the user cancelled
    // meanwhile, and the move's real status beats guessing. The commit is a second ssh command,
    // but ControlMaster turns it into a mux channel on the existing connection, not a new session.
    if cancel.is_cancelled() {
        cleanup();
        return Err(Error::Cancelled);
    }
    let commit = if replace {
        shell::commit_atomic(&tmp, &dst)
    } else {
        shell::commit_no_replace(&tmp, &dst)
    };
    if let Err(e) = sh.transport.run_checked(&key, &commit, &dst, sh.idle) {
        cleanup();
        return Err(e);
    }
    // Report 100% only after the commit succeeded, mirroring `download_job`.
    if done > last_sent {
        let _ = tx.send(TransferEvent::Progress {
            done,
            total: Some(total),
        });
    }
    Ok(done)
}

fn probe_host_key(sh: &Shared, url: &Url, cancel: &Cancel) -> Result<HostKeyPrompt, Error> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let host = url.host.clone();
    let port = url.port_or_default();
    // `-T` only bounds the TCP connect. A peer that accepts the socket and then stalls would block
    // `output()` forever, so run it through the bounded collector like every other remote call,
    // with the handshake bound so a stalled peer does not hold the dialog for the idle timeout.
    let mut cmd = std::process::Command::new(&sh.keyscan);
    cmd.args(["-T", "10", "-p", &port.to_string(), &host]);
    let bound = handshake_bound(sh.transport.connect_timeout_secs, sh.idle);
    let out = collect(
        Proc::spawn(cmd, false)?,
        &host,
        bound,
        cancel,
        MAX_COLLECTED,
    )?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (key_type, line) =
        pick_host_key(&text).ok_or_else(|| Error::ConnectionLost("no host key offered".into()))?;
    let fp = fingerprint(sh, &host, &line, cancel)?;
    Ok(HostKeyPrompt {
        host,
        port,
        key_type,
        fingerprint_sha256: fp,
        known_hosts_line: line,
    })
}

/// Prefer ed25519, then ecdsa, then rsa, from `ssh-keyscan` output.
#[must_use]
pub fn pick_host_key(scan_output: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = scan_output
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .collect();
    for want in ["ssh-ed25519", "ecdsa-sha2-nistp256", "ssh-rsa"] {
        if let Some(l) = lines
            .iter()
            .find(|l| l.split_whitespace().nth(1) == Some(want))
        {
            return Some((want.to_string(), (*l).to_string()));
        }
    }
    None
}

fn fingerprint(sh: &Shared, host: &str, line: &str, cancel: &Cancel) -> Result<String, Error> {
    let mut cmd = std::process::Command::new(&sh.keygen);
    cmd.args(["-lf", "-"]);
    fingerprint_from_cancelled(cmd, host, sh.idle, line, cancel)
}

/// Feeds `line` to `cmd` on stdin and returns the SHA256 fingerprint it prints. The write and the
/// wait both go through the bounded helpers: a keygen that stops reading, or never exits, is killed
/// and reaped after `idle` instead of blocking the worker.
fn fingerprint_from_cancelled(
    cmd: std::process::Command,
    host: &str,
    idle: Duration,
    line: &str,
    cancel: &Cancel,
) -> Result<String, Error> {
    let mut proc = Proc::spawn(cmd, true)?;
    let mut data = line.as_bytes().to_vec();
    data.push(b'\n');
    match proc.write_chunk(&data, cancel, idle) {
        // A keygen that exited early is reported by its output and status below.
        Ok(()) | Err(WriteFail::Broken) => {}
        Err(WriteFail::Stalled) => {
            proc.kill();
            return Err(Error::Timeout(host.to_string()));
        }
        Err(WriteFail::Cancelled) => {
            proc.kill();
            return Err(Error::Cancelled);
        }
    }
    // `-lf -` reads stdin to EOF before it prints, so close it before waiting for output.
    proc.close_stdin();
    let out = collect(proc, host, idle, cancel, MAX_COLLECTED)?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace()
        .find(|t| t.starts_with("SHA256:"))
        .map(str::to_string)
        .ok_or_else(|| Error::ConnectionLost("could not compute host key fingerprint".into()))
}

fn known_hosts_path() -> Result<PathBuf, Error> {
    let home = std::env::var_os("HOME").ok_or_else(|| Error::Io("HOME is not set".into()))?;
    Ok(PathBuf::from(home).join(".ssh").join("known_hosts"))
}

/// The `known_hosts` entry to append for `prompt`. It must be exactly one line of
/// `<host-or-[host]:port> <key-type> <key>` naming the host the user was shown; a prompt carrying
/// anything else (embedded newline, another host) is refused rather than written.
fn checked_known_hosts_line(prompt: &HostKeyPrompt) -> Result<&str, Error> {
    let line = prompt.known_hosts_line.trim();
    let bracketed = format!("[{}]:{}", prompt.host, prompt.port);
    let well_formed = !line.chars().any(char::is_control)
        && matches!(
            line.split_whitespace().collect::<Vec<_>>().as_slice(),
            [name, key_type, key, ..]
                if (*name == prompt.host || *name == bracketed)
                    && (key_type.starts_with("ssh-")
                        || key_type.starts_with("ecdsa-sha2-")
                        || key_type.starts_with("sk-"))
                    && !key.is_empty()
        );
    if well_formed {
        Ok(line)
    } else {
        Err(Error::InvalidUrl(
            "host key entry does not match the probed host".into(),
        ))
    }
}

/// Bytes to write before a new entry: a newline when `existing` is non-empty and lacks one, so
/// the entry is not joined onto the file's last line.
fn known_hosts_separator(existing: &str) -> &'static str {
    if existing.is_empty() || existing.ends_with('\n') {
        ""
    } else {
        "\n"
    }
}

fn trust_host_key(prompt: &HostKeyPrompt) -> Result<(), Error> {
    use std::os::unix::fs::OpenOptionsExt;
    let line = checked_known_hosts_line(prompt)?;
    let path = known_hosts_path()?;
    if let Some(dir) = path.parent() {
        ensure_private_dir(dir)?;
    }
    // A missing file is an empty list; any other read failure (non-UTF-8 bytes, permissions) must
    // not read as "no entries", or the changed-key guard below would be skipped and a conflicting
    // key appended.
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    if existing.lines().any(|l| l.trim() == line) {
        return Ok(());
    }
    let host_name = line.split_whitespace().next();
    if existing
        .lines()
        .any(|l| l.split_whitespace().next() == host_name)
    {
        // Same host name with a different key: never replace automatically.
        return Err(Error::HostKeyChanged {
            host: prompt.host.clone(),
            port: prompt.port,
        });
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)?;
    write!(f, "{}", known_hosts_separator(&existing))?;
    writeln!(f, "{line}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_prefix_splits_names_before_the_marker_and_keeps_rows() {
        let mut carry = b"dirlink\0other link\0\x1e\n-rw-r--r-- 1 0 0 3 1700000000 file\n".to_vec();
        let names = split_link_prefix_from(&mut carry, 0).expect("marker present");
        assert_eq!(
            names,
            HashSet::from(["dirlink".to_string(), "other link".to_string()])
        );
        assert_eq!(carry, b"-rw-r--r-- 1 0 0 3 1700000000 file\n");
    }

    #[test]
    fn link_prefix_waits_for_the_marker() {
        let mut partial = b"dirlink\0\x1e".to_vec();
        assert!(split_link_prefix_from(&mut partial, 0).is_none());
        assert_eq!(partial, b"dirlink\0\x1e");
        let mut empty_prefix = b"\x1e\nrow".to_vec();
        assert_eq!(
            split_link_prefix_from(&mut empty_prefix, 0),
            Some(HashSet::new())
        );
    }

    #[test]
    fn only_symlinks_named_in_the_prefix_become_directories() {
        let names = HashSet::from(["sub".to_string()]);
        let link = Entry {
            name: "sub".into(),
            kind: Kind::Symlink,
            size: 4,
            mtime: 0,
            mode: 0o777,
            link_target: Some("real".into()),
        };
        assert_eq!(mark_link_dir(link.clone(), &names).kind, Kind::Dir);
        let other = Entry {
            name: "other".into(),
            ..link.clone()
        };
        assert_eq!(mark_link_dir(other, &names).kind, Kind::Symlink);
        let file = Entry {
            name: "sub".into(),
            kind: Kind::File,
            ..link
        };
        assert_eq!(mark_link_dir(file, &names).kind, Kind::File);
    }

    #[test]
    fn link_prefix_gives_up_once_the_bound_is_passed() {
        let mut short = b"dirlink\0".to_vec();
        let mut scanned = 0usize;
        assert!(split_link_prefix_bounded_from(&mut short, &mut scanned).is_none());
        let mut huge = vec![b'x'; MAX_LINK_PREFIX + 1];
        let mut scanned = 0usize;
        assert_eq!(
            split_link_prefix_bounded_from(&mut huge, &mut scanned),
            Some((HashSet::new(), false))
        );
        assert_eq!(
            huge.len(),
            MAX_LINK_PREFIX + 1,
            "bytes stay in carry for row parsing"
        );
    }

    #[test]
    fn listing_stops_at_the_entry_bound() {
        assert!(ensure_listing_room(MAX_LIST_ENTRIES - 1).is_ok());
        assert!(matches!(
            ensure_listing_room(MAX_LIST_ENTRIES),
            Err(Error::Remote { .. })
        ));
    }

    #[test]
    fn fingerprint_reads_keygen_output_once_stdin_closes() {
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "cat >/dev/null; echo '256 SHA256:abc h (ED25519)'"]);
        let fp = fingerprint_from_cancelled(
            cmd,
            "h",
            Duration::from_secs(5),
            "h ssh-ed25519 AAAA",
            &Cancel::default(),
        )
        .expect("fingerprint");
        assert_eq!(fp, "SHA256:abc");
    }

    #[test]
    fn fingerprint_is_bounded_when_keygen_never_exits() {
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "exec sleep 30"]);
        let started = Instant::now();
        let r = fingerprint_from_cancelled(
            cmd,
            "h",
            Duration::from_millis(300),
            "h ssh-ed25519 AAAA",
            &Cancel::default(),
        );
        assert!(matches!(r, Err(Error::Timeout(_))), "{r:?}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "fingerprint waited {:?}",
            started.elapsed()
        );
    }

    fn prompt(host: &str, port: u16, line: &str) -> HostKeyPrompt {
        HostKeyPrompt {
            host: host.into(),
            port,
            key_type: "ssh-ed25519".into(),
            fingerprint_sha256: "SHA256:x".into(),
            known_hosts_line: line.into(),
        }
    }

    #[test]
    fn host_key_line_must_be_one_entry_for_the_probed_host() {
        let good = prompt("h.example", 22, "h.example ssh-ed25519 AAAAC3Nza");
        assert_eq!(
            checked_known_hosts_line(&good).unwrap(),
            "h.example ssh-ed25519 AAAAC3Nza"
        );
        let bracketed = prompt("h.example", 2222, "[h.example]:2222 ssh-ed25519 AAAA");
        assert!(checked_known_hosts_line(&bracketed).is_ok());
        let injected = prompt(
            "h.example",
            22,
            "h.example ssh-ed25519 AAAA\nevil.example ssh-ed25519 BBBB",
        );
        assert!(checked_known_hosts_line(&injected).is_err(), "newline");
        let other_host = prompt("h.example", 22, "evil.example ssh-ed25519 AAAA");
        assert!(checked_known_hosts_line(&other_host).is_err(), "host");
        let no_key = prompt("h.example", 22, "h.example ssh-ed25519");
        assert!(checked_known_hosts_line(&no_key).is_err(), "no key data");
        let blank = prompt("h.example", 22, "   ");
        assert!(checked_known_hosts_line(&blank).is_err(), "blank");
    }

    #[test]
    fn known_hosts_entry_never_joins_the_previous_line() {
        assert_eq!(known_hosts_separator(""), "");
        assert_eq!(known_hosts_separator("a ssh-rsa K\n"), "");
        assert_eq!(known_hosts_separator("a ssh-rsa K"), "\n");
    }

    #[test]
    fn part_file_takes_the_next_free_name_and_keeps_existing_files() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-rfs-part-keeps-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let local = dir.join("report.pdf");
        let kept = dir.join("report.pdf.flamewm-part");
        std::fs::write(&kept, b"the user's file").unwrap();

        let (part, file) = create_part_file(&local).unwrap();
        drop(file);
        assert_eq!(part, dir.join("report.pdf.flamewm-part-1"));
        assert_eq!(std::fs::read(&kept).unwrap(), b"the user's file");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn part_file_uses_the_plain_name_when_it_is_free() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-rfs-part-plain-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (part, file) = create_part_file(&dir.join("notes.txt")).unwrap();
        drop(file);
        assert_eq!(part, dir.join("notes.txt.flamewm-part"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
