//! Transport over the system OpenSSH client.
//!
//! Every connection shares one `ControlMaster` socket per (user, host, port) via `ControlPath=<dir>/%C`.
//! The first command opens the master; later commands multiplex over it, so each remote command
//! costs one round trip. `ServerAliveInterval` detects dead links; `ControlPersist` keeps the master.
//! Host keys are verified by ssh itself against ~/.`ssh/known_hosts` (`StrictHostKeyChecking=yes`).
//! `BatchMode=yes` forbids interactive prompts: auth is key or agent only.

use crate::Error;
use crate::cancel::Cancel;
use crate::pool::Connector;
use std::io::{self, Read, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ConnKey {
    pub user: Option<String>,
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug)]
pub struct Transport {
    pub ssh: PathBuf,
    pub control_dir: PathBuf,
    pub connect_timeout_secs: u32,
}

/// Floor of the adaptive wait: the slice used while bytes are arriving. Kept public for callers
/// that still size their own waits; `Proc::read` manages the effective interval internally.
pub const POLL: Duration = Duration::from_millis(25);
/// Ceiling of the adaptive wait, and therefore the worst-case cancellation latency.
pub const POLL_MAX: Duration = Duration::from_millis(200);
const CHUNK: usize = 64 * 1024;
/// Bounded in-flight chunks per pipe: 8 * 64 KiB = 512 KiB maximum before backpressure.
const CHANNEL_CAP: usize = 8;
/// Maximum number of 64 KiB buffers retained for reuse across both pump threads.
const BUF_POOL_CAP: usize = 4;
/// Diagnostics are classification-only; cap them at the producer so stderr can never fill a pipe
/// and stall the child (the stderr channel stays unbuffered on send and cannot deadlock).
const STDERR_CAP: usize = 32 * 1024;
/// Largest stdout a non-streaming command may return. Callers expect a few hundred bytes (stat,
/// HOME, mutations, `true`); anything larger is a runaway remote and is cut off, not buffered.
pub const MAX_COLLECTED: usize = 8 * 1024 * 1024;
/// How long a child may keep running after its stdout reached EOF before it is killed. Without
/// this bound, a remote command that closes stdout but never exits pins the worker in `wait()`.
const EXIT_GRACE: Duration = Duration::from_secs(5);
/// First reap probe after stdout EOF; doubles per probe up to [`EXIT_POLL_MAX`]. A child that is
/// already gone is reaped on the first probe, and a slow one costs at most ~20 ms of extra latency.
const EXIT_POLL_MIN: Duration = Duration::from_millis(1);
const EXIT_POLL_MAX: Duration = Duration::from_millis(20);
/// Longest a kill waits to reap its child. SIGKILL ends a process at once, except one stuck in an
/// uninterruptible kernel wait; past this bound the caller moves on instead of pinning its worker.
const KILL_REAP_MAX: Duration = Duration::from_secs(1);
/// Time allowed beyond `ConnectTimeout` for the rest of an ssh handshake (see [`handshake_bound`]).
const HANDSHAKE_SLACK: Duration = Duration::from_secs(5);
/// Stderr quiet window on finish. A child that exited on its own has already written its
/// diagnostics, so only a daemon still holding the pipe needs the short wait; a killed child keeps
/// the longer window.
const STDERR_QUIET_EXITED: Duration = Duration::from_millis(10);
const STDERR_QUIET_KILLED: Duration = Duration::from_millis(50);

/// Shared, bounded spare-buffer pool. `try_lock` only: neither pumps nor consumers may block on
/// pool maintenance, so a full or contended pool simply drops the buffer instead of deadlocking.
#[derive(Clone, Default)]
struct BufPool(Arc<Mutex<Vec<Vec<u8>>>>);

impl BufPool {
    fn take(&self) -> Vec<u8> {
        self.0
            .try_lock()
            .ok()
            .and_then(|mut v| v.pop())
            .unwrap_or_default()
    }

    fn put(&self, mut buf: Vec<u8>) {
        buf.clear();
        if let Ok(mut v) = self.0.try_lock()
            && v.len() < BUF_POOL_CAP
            && buf.capacity() >= CHUNK
        {
            v.push(buf);
        }
    }
}

fn take_chunk_buf(pool: &BufPool) -> Vec<u8> {
    let mut buf = pool.take();
    buf.resize(CHUNK, 0);
    buf
}

/// One received chunk. Dropping it returns its buffer to the shared pool, so steady-state
/// streaming moves buffers instead of allocating a fresh Vec for every read.
pub struct Chunk {
    bytes: Vec<u8>,
    pool: BufPool,
}

impl Chunk {
    fn new(bytes: Vec<u8>, pool: BufPool) -> Self {
        Self { bytes, pool }
    }
}

impl Deref for Chunk {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        self.pool.put(std::mem::take(&mut self.bytes));
    }
}

/// Exponential idle backoff. Data resets the slice; quiet periods double it up to a hard bound,
/// replacing the fixed 25 ms wake train without losing cancellation or idle-timeout checks.
#[derive(Clone, Debug)]
struct PollBackoff {
    min: Duration,
    max: Duration,
    current: Duration,
}

impl PollBackoff {
    fn new(min: Duration, max: Duration) -> Self {
        Self {
            min,
            max,
            current: min,
        }
    }

    fn slice(&self) -> Duration {
        self.current
    }

    fn on_idle(&mut self) {
        self.current = (self.current * 2).min(self.max);
    }

    fn on_data(&mut self) {
        self.current = self.min;
    }
}

fn recv_adaptive<T>(rx: &Receiver<T>, backoff: &mut PollBackoff) -> Result<T, RecvTimeoutError> {
    match rx.recv_timeout(backoff.slice()) {
        Ok(v) => {
            backoff.on_data();
            Ok(v)
        }
        Err(RecvTimeoutError::Timeout) => {
            backoff.on_idle();
            Err(RecvTimeoutError::Timeout)
        }
        Err(e) => Err(e),
    }
}

pub enum ReadEvent {
    Data(Chunk),
    Idle,
    Eof,
}

/// A running child with stdout/stderr pumped by reader threads over bounded channels. The bound
/// gives the child backpressure instead of unbounded memory growth; cancellation/idle timeouts
/// still drain via `read`/`finish`, so a full channel cannot pin a pump thread.
pub struct Proc {
    child: Child,
    stdout: Receiver<Vec<u8>>,
    stderr: Receiver<Vec<u8>>,
    stdin: Option<StdinPipe>,
    /// The stdin buffer the writer handed back with its last ack, reused by the next write.
    spare: Vec<u8>,
    pool: BufPool,
    backoff: PollBackoff,
    /// Set by the stdout pump when the pipe fails with a real read error (not EOF).
    read_failed: Arc<AtomicBool>,
}

/// Why a stdin write did not complete. The caller decides how to stop the child; `Stalled` means
/// the remote stopped reading for longer than the idle bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteFail {
    Cancelled,
    Stalled,
    Broken,
}

/// Stdin is written by a dedicated thread so a child that stops reading can never block the
/// caller. Exactly one chunk is in flight: `write_chunk` waits for its ack before the next send,
/// so the one-slot channel never blocks the sender.
struct StdinPipe {
    tx: SyncSender<Vec<u8>>,
    /// Write outcome plus the chunk's buffer, returned for reuse.
    ack: Receiver<(bool, Vec<u8>)>,
}

/// Spawns the writer thread. It exits on the first write error or once `close_stdin` drops the
/// sender, and dropping the `ChildStdin` there delivers EOF to the child. Nothing joins it: a
/// writer stuck on a pipe that a daemon still holds stays detached and cannot block the caller.
fn stdin_pipe(mut w: ChildStdin) -> StdinPipe {
    let (tx, rx) = sync_channel::<Vec<u8>>(1);
    let (ack_tx, ack) = channel::<(bool, Vec<u8>)>();
    thread::spawn(move || {
        for chunk in rx {
            let ok = w.write_all(&chunk).is_ok();
            if ack_tx.send((ok, chunk)).is_err() || !ok {
                break;
            }
        }
    });
    StdinPipe { tx, ack }
}

/// Forwards `r` in chunks until EOF. A read error is not EOF: it sets `failed` before the channel
/// closes, so [`Proc::finish`] can report the stream as incomplete instead of a clean exit. A signal
/// interrupting the read is retried, since it says nothing about the stream.
fn pump(
    mut r: impl Read + Send + 'static,
    pool: BufPool,
    failed: Arc<AtomicBool>,
) -> Receiver<Vec<u8>> {
    let (tx, rx) = sync_channel(CHANNEL_CAP);
    thread::spawn(move || {
        let mut buf = take_chunk_buf(&pool);
        loop {
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    buf.truncate(n);
                    let out = std::mem::take(&mut buf);
                    if tx.send(out).is_err() {
                        break;
                    }
                    buf = take_chunk_buf(&pool);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    failed.store(true, Ordering::Release);
                    break;
                }
            }
        }
        pool.put(buf);
    });
    rx
}

/// Stderr stays on an unbounded send side so the child is never backpressured on diagnostics, but
/// the producer caps total bytes; beyond that it drains and discards.
fn pump_stderr(mut r: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut scratch = vec![0u8; 4096];
        let mut total = 0usize;
        loop {
            match r.read(&mut scratch) {
                Ok(0) => break,
                // A signal interrupting the read says nothing about the stream; `pump` retries it too.
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
                Ok(n) => {
                    let take = n.min(STDERR_CAP.saturating_sub(total));
                    if take == 0 {
                        continue;
                    }
                    total += take;
                    if tx.send(scratch[..take].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    rx
}

impl Proc {
    pub(crate) fn spawn(mut cmd: Command, with_stdin: bool) -> Result<Self, Error> {
        let program = cmd.get_program().to_string_lossy().into_owned();
        cmd.stdin(if with_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::Io(format!("cannot run {program}: {e}")))?;
        let pool = BufPool::default();
        // Take every pipe before pumping: a `?` between spawn and the `Proc` owner would drop
        // `Child`, which neither kills nor reaps, leaking the just-spawned child. Taking the
        // handles first keeps every early return behind an explicit reap.
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stdin = child.stdin.take();
        let Some(stdout) = stdout else {
            reap_child(&mut child);
            return Err(Error::Io("no stdout pipe".into()));
        };
        let Some(stderr) = stderr else {
            reap_child(&mut child);
            return Err(Error::Io("no stderr pipe".into()));
        };
        let read_failed = Arc::new(AtomicBool::new(false));
        let stdout = pump(stdout, pool.clone(), Arc::clone(&read_failed));
        let stderr = pump_stderr(stderr);
        let stdin = stdin.map(stdin_pipe);
        Ok(Self {
            child,
            stdout,
            stderr,
            stdin,
            spare: Vec::new(),
            pool,
            backoff: PollBackoff::new(POLL, POLL_MAX),
            read_failed,
        })
    }

    /// Wait for the next chunk. The wait starts at [`POLL`] and doubles only while the pipe is
    /// quiet, capped by [`POLL_MAX`]; arriving bytes reset it immediately. Cancellation and idle
    /// timeouts remain checks on every wake, with cancellation latency bounded by `POLL_MAX`.
    #[must_use]
    pub fn read(&mut self) -> ReadEvent {
        match recv_adaptive(&self.stdout, &mut self.backoff) {
            Ok(bytes) => ReadEvent::Data(Chunk::new(bytes, self.pool.clone())),
            Err(RecvTimeoutError::Timeout) => ReadEvent::Idle,
            Err(RecvTimeoutError::Disconnected) => ReadEvent::Eof,
        }
    }

    /// Write one chunk to the child's stdin, waiting for the writer thread to confirm it. Returns
    /// once the chunk is written, or with a [`WriteFail`] as soon as `cancel` is set or no progress
    /// is made for `idle`. The caller must kill the child on `Cancelled` or `Stalled`.
    pub fn write_chunk(
        &mut self,
        data: &[u8],
        cancel: &Cancel,
        idle: Duration,
    ) -> Result<(), WriteFail> {
        let pipe = self.stdin.as_ref().ok_or(WriteFail::Broken)?;
        // Copy into the buffer the writer returned last time: no allocation per chunk.
        let mut buf = std::mem::take(&mut self.spare);
        buf.clear();
        buf.extend_from_slice(data);
        if pipe.tx.send(buf).is_err() {
            return Err(WriteFail::Broken);
        }
        let started = Instant::now();
        loop {
            if cancel.is_cancelled() {
                return Err(WriteFail::Cancelled);
            }
            match pipe.ack.recv_timeout(POLL_MAX) {
                Ok((true, buf)) => {
                    self.spare = buf;
                    return Ok(());
                }
                Ok((false, _)) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(WriteFail::Broken);
                }
                Err(RecvTimeoutError::Timeout) => {
                    if started.elapsed() > idle {
                        return Err(WriteFail::Stalled);
                    }
                }
            }
        }
    }

    pub fn close_stdin(&mut self) {
        self.stdin.take();
    }

    pub fn kill(&mut self) {
        // Dropping `Child` does not reap: every timeout/cancel would otherwise leave a zombie
        // until the whole process exits. Ark reaps after kill (kerfuffle/cliinterface.cpp:675).
        let _ = kill_and_reap(&mut self.child);
    }

    /// Wait for exit and collect stderr. Call after stdout reached EOF or after `kill`.
    #[must_use]
    pub fn finish(self) -> (i32, String) {
        self.finish_within(EXIT_GRACE)
    }

    /// Like [`Proc::finish`] with an explicit exit grace period.
    #[must_use]
    pub fn finish_within(mut self, grace: Duration) -> (i32, String) {
        self.close_stdin();
        let (mut status, exited) = self.wait_exit(grace);
        let quiet = if exited {
            STDERR_QUIET_EXITED
        } else {
            STDERR_QUIET_KILLED
        };
        let mut err = Vec::new();
        // Drain whatever stderr arrives; stop once the pipe is quiet (a ControlPersist master may
        // keep an inherited fd open briefly, so do not wait for full disconnect).
        while let Ok(chunk) = self.stderr.recv_timeout(quiet) {
            err.extend_from_slice(&chunk);
        }
        let mut text = String::from_utf8_lossy(&err).into_owned();
        // The stream broke on our side: the output is incomplete whatever ssh's status says.
        if self.read_failed.load(Ordering::Acquire) {
            status = if status == 0 { -1 } else { status };
            text = format!("local read from ssh failed\n{text}");
        }
        (status, text)
    }

    /// Reap the child, waiting at most `grace`. A child still running after that is killed and
    /// reaped, so the caller never blocks on a process that ignores its closed stdout. Returns the
    /// exit code and whether the child exited on its own (`false` means it was killed).
    fn wait_exit(&mut self, grace: Duration) -> (i32, bool) {
        if let Some(status) = poll_exit(&mut self.child, grace) {
            return (status.code().unwrap_or(-1), true);
        }
        (kill_and_reap(&mut self.child), false)
    }
}

/// Polls `child` until it exits or `bound` passes, backing off from [`EXIT_POLL_MIN`] to
/// [`EXIT_POLL_MAX`]. `Child` has no timed wait, and its kill handle must stay on this thread, so
/// the bound is this probe loop rather than a helper thread that could not be killed.
fn poll_exit(child: &mut Child, bound: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + bound;
    let mut pause = EXIT_POLL_MIN;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    return None;
                }
                thread::sleep(pause.min(deadline - now));
                pause = exit_backoff(pause);
            }
            Err(_) => return None,
        }
    }
}

/// Kill `child` and reap it within [`KILL_REAP_MAX`]. Returns its exit code, or -1 when it was
/// killed by a signal or could not be reaped in time.
fn kill_and_reap(child: &mut Child) -> i32 {
    let _ = child.kill();
    poll_exit(child, KILL_REAP_MAX)
        .and_then(|s| s.code())
        .unwrap_or(-1)
}

/// Kill and reap a child. `Child`'s drop does neither, so every path that owns a spawned child
/// must call this (or hand it to a `Proc`).
fn reap_child(child: &mut Child) {
    let _ = kill_and_reap(child);
}

/// Longest a connection attempt (`ssh true`, `ssh-keyscan`) may run before it is abandoned: the
/// connect timeout plus slack for the rest of the handshake, capped by the idle bound. Without
/// this, a peer that accepts TCP and then stalls holds a worker for the whole idle timeout.
#[must_use]
pub(crate) fn handshake_bound(connect_timeout_secs: u32, idle: Duration) -> Duration {
    let connect = Duration::from_secs(u64::from(connect_timeout_secs).max(1));
    (connect + HANDSHAKE_SLACK).min(idle)
}

impl Drop for Proc {
    /// A `Proc` dropped without `finish` (a caller's early `?` inside its read loop) would
    /// otherwise leave the ssh child running and unreaped: dropping `Child` neither kills nor
    /// waits. Kill and reap here so no path leaves a zombie or a live child. After `finish`
    /// the child is already reaped, so `kill` returns `EINVAL` (ignored) and `wait` returns the
    /// cached status; std guards `kill` on that status, so a recycled pid is never signalled.
    fn drop(&mut self) {
        reap_child(&mut self.child);
    }
}

/// Next reap-probe pause: doubles, capped at [`EXIT_POLL_MAX`].
#[must_use]
fn exit_backoff(pause: Duration) -> Duration {
    (pause * 2).min(EXIT_POLL_MAX)
}

/// Read `p` to EOF, collecting stdout. Fails on `cancel`, on `idle` without output, and when the
/// output would exceed `cap` bytes; the child is killed and reaped on every failure path.
pub(crate) fn collect(
    mut p: Proc,
    host: &str,
    idle: Duration,
    cancel: &Cancel,
    cap: usize,
) -> Result<Collected, Error> {
    let mut stdout = Vec::new();
    let mut last = Instant::now();
    loop {
        if cancel.is_cancelled() {
            p.kill();
            return Err(Error::Cancelled);
        }
        match p.read() {
            ReadEvent::Data(d) => {
                if stdout.len().saturating_add(d.len()) > cap {
                    p.kill();
                    return Err(Error::Remote {
                        status: 0,
                        message: format!("output larger than {cap} bytes"),
                    });
                }
                stdout.extend_from_slice(&d);
                last = Instant::now();
            }
            ReadEvent::Idle => {
                if last.elapsed() > idle {
                    p.kill();
                    return Err(Error::Timeout(host.to_string()));
                }
            }
            ReadEvent::Eof => break,
        }
    }
    let (status, stderr) = p.finish();
    Ok(Collected {
        status,
        stdout,
        stderr,
    })
}

/// Result of a non-streaming remote command.
pub struct Collected {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Transport {
    /// ssh invocation for `key`. `mux_op` is `-O check|exit`; `remote` is the command to run.
    #[must_use]
    pub fn ssh_command(
        &self,
        key: &ConnKey,
        mux_op: Option<&str>,
        remote: Option<&str>,
    ) -> Command {
        let mut cmd = Command::new(&self.ssh);
        let control_path = format!("ControlPath={}/%C", self.control_dir.display());
        let connect_timeout = format!("ConnectTimeout={}", self.connect_timeout_secs);
        for opt in [
            "BatchMode=yes",
            "StrictHostKeyChecking=yes",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=3",
            "ControlMaster=auto",
            "ControlPersist=600",
            connect_timeout.as_str(),
            control_path.as_str(),
        ] {
            cmd.arg("-o").arg(opt);
        }
        if let Some(op) = mux_op {
            cmd.arg("-O").arg(op);
        }
        cmd.arg("-p").arg(key.port.to_string());
        if let Some(user) = &key.user {
            cmd.arg("-l").arg(user);
        }
        // `--` ends ssh's option parsing so a host beginning with `-` is never an option.
        cmd.arg("--").arg(&key.host);
        if let Some(r) = remote {
            cmd.arg(r);
        }
        cmd
    }

    /// Start a streaming remote command (stdin piped when `with_stdin`).
    pub fn spawn(&self, key: &ConnKey, remote: &str, with_stdin: bool) -> Result<Proc, Error> {
        Proc::spawn(self.ssh_command(key, None, Some(remote)), with_stdin)
    }

    /// Run a remote command to completion, enforcing an idle timeout and honouring cancellation.
    pub fn run(
        &self,
        key: &ConnKey,
        remote: &str,
        idle: Duration,
        cancel: &Cancel,
    ) -> Result<Collected, Error> {
        let p = self.spawn(key, remote, false)?;
        collect(p, &key.host, idle, cancel, MAX_COLLECTED)
    }

    /// Like `run`, but maps non-zero status to a typed error.
    pub fn run_checked(
        &self,
        key: &ConnKey,
        remote: &str,
        path: &str,
        idle: Duration,
    ) -> Result<Vec<u8>, Error> {
        self.run_checked_cancelled(key, remote, path, idle, &Cancel::default())
    }

    /// [`Self::run_checked`] honouring `cancel`: a navigation/close cancel kills the child
    /// (bounded by the collector's poll slice) instead of waiting out the idle timeout.
    pub fn run_checked_cancelled(
        &self,
        key: &ConnKey,
        remote: &str,
        path: &str,
        idle: Duration,
        cancel: &Cancel,
    ) -> Result<Vec<u8>, Error> {
        let c = self.run(key, remote, idle, cancel)?;
        if c.status == 0 {
            Ok(c.stdout)
        } else {
            Err(classify(c.status, &c.stderr, key, path))
        }
    }

    pub fn control_dir_ensure(&self) -> io::Result<()> {
        ensure_private_dir(&self.control_dir)
    }
}

pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "control dir {} is not a directory (symlink or special file)",
                dir.display()
            ),
        ));
    }
    let uid = current_uid()?;
    if meta.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "control dir {} is owned by uid {}, not effective uid {uid}",
                dir.display(),
                meta.uid()
            ),
        ));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Effective uid of the current process, read from `/proc/self` without libc.
pub(crate) fn current_uid() -> io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata("/proc/self")?.uid())
}

/// Map an ssh/remote failure to a typed error. ssh uses status 255 for its own failures; any other
/// status came from the remote command. Secrets are never present in ssh's diagnostics.
#[must_use]
pub fn classify(status: i32, stderr: &str, key: &ConnKey, path: &str) -> Error {
    let first = stderr
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string();
    if status == 255 {
        // A changed key prints its banner and then the generic "Host key verification failed."
        // line, so the changed-key markers must be tested first or a key change would be shown
        // as a first-time "trust this server?" prompt.
        if stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
            || (stderr.contains("Host key for") && stderr.contains("has changed"))
        {
            return Error::HostKeyChanged {
                host: key.host.clone(),
                port: key.port,
            };
        }
        if stderr.contains("Host key verification failed") {
            return Error::HostKeyUnknown {
                host: key.host.clone(),
                port: key.port,
            };
        }
        if stderr.contains("Permission denied") {
            let password_possible =
                stderr.contains("password") || stderr.contains("keyboard-interactive");
            return Error::AuthFailed {
                host: key.host.clone(),
                password_possible,
            };
        }
        if stderr.contains("timed out") {
            return Error::Timeout(key.host.clone());
        }
        return Error::ConnectionLost(first);
    }
    if stderr.contains("No such file or directory") {
        return Error::NotFound(path.to_string());
    }
    if stderr.contains("Permission denied") {
        return Error::PermissionDenied(path.to_string());
    }
    if stderr.contains("Is a directory") {
        return Error::IsDirectory(path.to_string());
    }
    if status == 17 || stderr.contains("File exists") {
        return Error::AlreadyExists(path.to_string());
    }
    Error::Remote {
        status,
        message: first,
    }
}

/// Connection establishment and liveness for the pool, implemented with ssh's mux commands.
#[derive(Clone, Debug)]
pub struct SshConnector {
    pub transport: Transport,
    pub idle: Duration,
}

impl SshConnector {
    /// Run an `ssh -O check|exit` mux command with a hard bound. `Command::status()` has no
    /// timeout: a master that accepts the socket but never answers would pin a worker forever.
    /// `ConnectTimeout` only covers the TCP handshake, not this unix-socket control request.
    fn mux_status(&self, cmd: Command) -> Option<i32> {
        self.mux_status_cancelled(cmd, &Cancel::default())
    }

    fn mux_status_cancelled(&self, cmd: Command, cancel: &Cancel) -> Option<i32> {
        let mut proc = Proc::spawn(cmd, false).ok()?;
        let bound = Duration::from_secs(u64::from(self.transport.connect_timeout_secs).max(1));
        let deadline = Instant::now() + bound;
        loop {
            match proc.read() {
                // Dropping the chunk returns its buffer to the pool.
                ReadEvent::Data(_) | ReadEvent::Idle => {}
                ReadEvent::Eof => break,
            }
            if cancel.is_cancelled() || Instant::now() >= deadline {
                proc.kill();
                return None;
            }
        }
        Some(proc.finish().0)
    }
}

impl Connector for SshConnector {
    fn establish(&self, key: &ConnKey) -> Result<(), Error> {
        self.establish_cancelled(key, &Cancel::default())
    }

    fn establish_cancelled(&self, key: &ConnKey, cancel: &Cancel) -> Result<(), Error> {
        self.transport.control_dir_ensure()?;
        // `true` opens the ControlMaster; ControlPersist keeps it after this command exits.
        // The collector enforces `cancel` (kill within one poll slice) and the handshake bound, so
        // a peer that accepts TCP then stalls cannot pin the worker past either.
        let bound = handshake_bound(self.transport.connect_timeout_secs, self.idle);
        let c = self.transport.run(key, "true", bound, cancel)?;
        if c.status == 0 {
            Ok(())
        } else {
            Err(classify(c.status, &c.stderr, key, ""))
        }
    }

    fn is_alive(&self, key: &ConnKey) -> bool {
        self.is_alive_cancelled(key, &Cancel::default())
    }

    fn is_alive_cancelled(&self, key: &ConnKey, cancel: &Cancel) -> bool {
        let cmd = self.transport.ssh_command(key, Some("check"), None);
        self.mux_status_cancelled(cmd, cancel)
            .is_some_and(|status| status == 0)
    }

    fn close(&self, key: &ConnKey) {
        let cmd = self.transport.ssh_command(key, Some("exit"), None);
        let _ = self.mux_status(cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn key() -> ConnKey {
        ConnKey {
            user: Some("ubuntu".into()),
            host: "h.example".into(),
            port: 22,
        }
    }

    #[test]
    fn classifies_ssh_failures() {
        assert!(matches!(
            classify(255, "Host key verification failed.", &key(), ""),
            Error::HostKeyUnknown { .. }
        ));
        assert!(matches!(
            classify(
                255,
                "@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@",
                &key(),
                ""
            ),
            Error::HostKeyChanged { .. }
        ));
        assert!(matches!(
            classify(255, "ubuntu@h: Permission denied (publickey).", &key(), ""),
            Error::AuthFailed {
                password_possible: false,
                ..
            }
        ));
        assert!(matches!(
            classify(255, "Permission denied (publickey,password).", &key(), ""),
            Error::AuthFailed {
                password_possible: true,
                ..
            }
        ));
        assert!(matches!(
            classify(
                255,
                "ssh: connect to host h port 22: Connection timed out",
                &key(),
                ""
            ),
            Error::Timeout(_)
        ));
        assert!(matches!(
            classify(255, "ssh: Could not resolve hostname", &key(), ""),
            Error::ConnectionLost(_)
        ));
    }

    #[test]
    fn classifies_remote_failures() {
        assert!(
            matches!(classify(2, "ls: cannot access 'x': No such file or directory", &key(), "/x"), Error::NotFound(p) if p == "/x")
        );
        assert!(matches!(
            classify(1, "cat: a: Permission denied", &key(), "/a"),
            Error::PermissionDenied(_)
        ));
        assert!(matches!(
            classify(17, "", &key(), "/a"),
            Error::AlreadyExists(_)
        ));
        assert!(matches!(
            classify(1, "cat: d: Is a directory", &key(), "/d"),
            Error::IsDirectory(_)
        ));
        assert!(matches!(
            classify(5, "boom", &key(), "/a"),
            Error::Remote { status: 5, .. }
        ));
    }

    #[test]
    fn ssh_args_pin_security_options_and_no_prompts() {
        let t = Transport {
            ssh: "ssh".into(),
            control_dir: "/run/u/flamewm-rfs".into(),
            connect_timeout_secs: 10,
        };
        let cmd = t.ssh_command(&key(), None, Some("true"));
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|a| a == "BatchMode=yes"));
        assert!(args.iter().any(|a| a == "StrictHostKeyChecking=yes"));
        assert!(
            args.iter()
                .any(|a| a == "ControlPath=/run/u/flamewm-rfs/%C")
        );
        assert!(!args.iter().any(|a| a.contains("StrictHostKeyChecking=no")));
        let host_pos = args.iter().position(|a| a == "h.example").unwrap();
        assert_eq!(args[host_pos + 1], "true");
        assert_eq!(args[host_pos - 1], "--");
    }

    #[test]
    fn adaptive_wait_bounds_idle_wakes_and_resets_on_data() {
        let mut backoff = PollBackoff::new(POLL, POLL_MAX);
        let mut elapsed = Duration::ZERO;
        let mut wakes = 0;
        while elapsed < Duration::from_secs(1) {
            elapsed += backoff.slice();
            backoff.on_idle();
            wakes += 1;
        }
        // A fixed 25 ms slice would wake 40 times in the same second.
        assert!(wakes <= 8, "idle wakes in 1s: {wakes}");
        assert_eq!(backoff.slice(), POLL_MAX, "idle slice must stay capped");
        backoff.on_data();
        assert_eq!(backoff.slice(), POLL, "data must restore the floor slice");
    }

    #[test]
    fn adaptive_receive_reduces_real_idle_wakes() {
        let (tx, rx) = channel::<u8>();
        let _keep_connected = tx;
        let mut backoff = PollBackoff::new(Duration::from_millis(1), Duration::from_millis(8));
        let deadline = Instant::now() + Duration::from_millis(40);
        let mut wakes = 0;
        while Instant::now() < deadline {
            assert!(matches!(
                recv_adaptive(&rx, &mut backoff),
                Err(RecvTimeoutError::Timeout)
            ));
            wakes += 1;
        }
        assert!(wakes <= 10, "idle wakes in 40ms: {wakes}");
    }

    #[test]
    fn pump_channel_is_bounded_and_unblocks_on_drain() {
        let (tx, rx) = sync_channel::<u8>(CHANNEL_CAP);
        for i in 0..CHANNEL_CAP {
            tx.send(u8::try_from(i).expect("test capacity fits u8"))
                .expect("capacity slots accept immediately");
        }
        let (done_tx, done_rx) = channel();
        let producer = tx.clone();
        thread::spawn(move || {
            producer.send(99).expect("queued slot accepted");
            let _ = done_tx.send(());
        });
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_millis(20)),
            Err(RecvTimeoutError::Timeout)
        ));
        assert_eq!(rx.recv().expect("drain one slot"), 0);
        done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("send unblocks after a slot is drained");
    }

    #[test]
    fn buffer_pool_recycles_and_caps_retained_buffers() {
        let pool = BufPool::default();
        let held: Vec<Vec<u8>> = (0..BUF_POOL_CAP + 3)
            .map(|_| take_chunk_buf(&pool))
            .collect();
        for buf in held {
            pool.put(buf);
        }
        let retained = (0..BUF_POOL_CAP + 3)
            .filter(|_| pool.take().capacity() >= CHUNK)
            .count();
        assert_eq!(retained, BUF_POOL_CAP);
        assert!(pool.take().is_empty(), "pool must not grow past its cap");
    }

    #[test]
    fn chunk_drop_returns_its_buffer_to_the_pool() {
        let pool = BufPool::default();
        let chunk = Chunk::new(take_chunk_buf(&pool), pool.clone());
        assert_eq!(chunk.len(), CHUNK);
        drop(chunk);
        assert!(pool.take().capacity() >= CHUNK);
    }

    fn local_sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(script);
        cmd
    }

    #[test]
    fn collect_cuts_off_output_beyond_the_cap() {
        let big = Proc::spawn(local_sh("head -c 300000 /dev/zero"), false).expect("spawn");
        let Err(err) = collect(
            big,
            "h",
            Duration::from_secs(5),
            &Cancel::default(),
            100_000,
        ) else {
            panic!("output past the cap must fail");
        };
        assert!(matches!(err, Error::Remote { .. }), "{err:?}");

        let small = Proc::spawn(local_sh("head -c 1000 /dev/zero"), false).expect("spawn");
        let ok = collect(
            small,
            "h",
            Duration::from_secs(5),
            &Cancel::default(),
            100_000,
        )
        .expect("output under the cap");
        assert_eq!(ok.stdout.len(), 1000);
        assert_eq!(ok.status, 0);
    }

    #[test]
    fn finish_reaps_a_child_that_outlives_its_stdout() {
        // stdout closes at once, then the child sleeps far longer than the grace period.
        let p = Proc::spawn(local_sh("exec >&-; exec sleep 30"), false).expect("spawn");
        let started = Instant::now();
        let (status, _) = p.finish_within(Duration::from_millis(200));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "finish waited {:?}",
            started.elapsed()
        );
        assert_ne!(status, 0, "a killed child must not report success");
    }

    #[test]
    fn exit_backoff_doubles_and_stays_capped() {
        let mut pause = EXIT_POLL_MIN;
        let mut seen = Vec::new();
        for _ in 0..8 {
            seen.push(pause);
            pause = exit_backoff(pause);
        }
        assert_eq!(seen[0], Duration::from_millis(1));
        assert_eq!(seen[1], Duration::from_millis(2));
        assert_eq!(seen[4], Duration::from_millis(16));
        assert_eq!(seen[5], EXIT_POLL_MAX);
        assert_eq!(pause, EXIT_POLL_MAX, "pause must not grow past the cap");
    }

    #[test]
    fn finish_reports_the_status_of_a_child_that_exited_on_its_own() {
        // Stderr is not asserted: the pump may lag the 10 ms quiet window under load.
        let p = Proc::spawn(local_sh("echo boom >&2; exit 3"), false).expect("spawn");
        let started = Instant::now();
        let (status, _) = p.finish_within(Duration::from_secs(5));
        assert_eq!(status, 3);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn write_chunk_stalls_bounded_when_the_remote_stops_reading() {
        // `exec sleep` never reads stdin, so 1 MiB cannot fit through the 64 KiB pipe.
        let mut p = Proc::spawn(local_sh("exec sleep 30"), true).expect("spawn");
        let started = Instant::now();
        let big = vec![7u8; 1024 * 1024];
        let r = p.write_chunk(&big, &Cancel::default(), Duration::from_millis(300));
        assert_eq!(r, Err(WriteFail::Stalled));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "write waited {:?}",
            started.elapsed()
        );
        p.kill();
    }

    #[test]
    fn write_chunk_honours_cancel_while_blocked() {
        let mut p = Proc::spawn(local_sh("exec sleep 30"), true).expect("spawn");
        let cancel = Cancel::new();
        let setter = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            setter.cancel();
        });
        let started = Instant::now();
        let r = p.write_chunk(&vec![1u8; 1024 * 1024], &cancel, Duration::from_secs(30));
        assert_eq!(r, Err(WriteFail::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(5));
        p.kill();
    }

    #[test]
    fn write_chunk_reports_a_child_that_already_exited_as_broken() {
        let mut p = Proc::spawn(local_sh("exec true"), true).expect("spawn");
        let r = p.write_chunk(
            &vec![1u8; 1024 * 1024],
            &Cancel::default(),
            Duration::from_secs(5),
        );
        assert_eq!(r, Err(WriteFail::Broken));
        p.kill();
    }

    fn unique_test_dir(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "flamewm-rfs-test-{}-{name}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn ensure_private_dir_creates_fresh_dir_0700() {
        use std::os::unix::fs::MetadataExt;
        let dir = unique_test_dir("fresh");
        ensure_private_dir(&dir).expect("fresh dir created");
        let meta = std::fs::symlink_metadata(&dir).expect("metadata");
        assert!(meta.file_type().is_dir());
        assert_eq!(meta.mode() & 0o777, 0o700);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn ensure_private_dir_tightens_owned_permissive_dir() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = unique_test_dir("permissive");
        std::fs::create_dir(&dir).expect("create");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).expect("chmod 0777");
        ensure_private_dir(&dir).expect("tightened");
        let meta = std::fs::symlink_metadata(&dir).expect("metadata");
        assert!(meta.file_type().is_dir());
        assert_eq!(meta.mode() & 0o777, 0o700);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn ensure_private_dir_rejects_symlink_to_dir() {
        use std::os::unix::fs::symlink;
        let base = unique_test_dir("symlink");
        let target = base.join("target");
        let link = base.join("link");
        std::fs::create_dir_all(&target).expect("target");
        symlink(&target, &link).expect("symlink");
        let err = ensure_private_dir(&link).expect_err("symlink rejected");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        std::fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn write_chunk_round_trips_through_cat() {
        let mut p = Proc::spawn(local_sh("exec cat"), true).expect("spawn");
        for part in [&b"hello "[..], &b"stdin"[..]] {
            p.write_chunk(part, &Cancel::default(), Duration::from_secs(5))
                .expect("chunk accepted");
        }
        p.close_stdin();
        let out =
            collect(p, "h", Duration::from_secs(5), &Cancel::default(), 1000).expect("collect");
        assert_eq!(out.stdout, b"hello stdin");
        assert_eq!(out.status, 0);
    }

    /// Scripted reader: each step is data, a read error, or (once drained) EOF.
    struct Scripted(std::collections::VecDeque<io::Result<&'static [u8]>>);

    impl Read for Scripted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.pop_front() {
                Some(Ok(bytes)) => {
                    buf[..bytes.len()].copy_from_slice(bytes);
                    Ok(bytes.len())
                }
                Some(Err(e)) => Err(e),
                None => Ok(0),
            }
        }
    }

    #[test]
    fn pump_retries_interrupted_reads_and_keeps_every_byte() {
        let r = Scripted(
            [
                Err(io::Error::from(io::ErrorKind::Interrupted)),
                Ok(&b"abc"[..]),
                Err(io::Error::from(io::ErrorKind::Interrupted)),
                Ok(&b"def"[..]),
            ]
            .into(),
        );
        let failed = Arc::new(AtomicBool::new(false));
        let rx = pump(r, BufPool::default(), Arc::clone(&failed));
        let got: Vec<u8> = rx.iter().flatten().collect();
        assert_eq!(got, b"abcdef");
        assert!(!failed.load(Ordering::Acquire));
    }

    #[test]
    fn pump_reports_a_read_error_instead_of_clean_eof() {
        let r = Scripted(
            [
                Ok(&b"partial"[..]),
                Err(io::Error::other("pipe broke")),
                Ok(&b"never"[..]),
            ]
            .into(),
        );
        let failed = Arc::new(AtomicBool::new(false));
        let rx = pump(r, BufPool::default(), Arc::clone(&failed));
        let got: Vec<u8> = rx.iter().flatten().collect();
        assert_eq!(got, b"partial");
        assert!(failed.load(Ordering::Acquire), "error must be flagged");
    }

    #[test]
    fn kill_reaps_a_running_child_promptly() {
        let mut p = Proc::spawn(local_sh("exec sleep 30"), false).expect("spawn");
        let started = Instant::now();
        p.kill();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "kill waited {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn handshake_bound_follows_connect_timeout_and_is_capped_by_idle() {
        assert_eq!(
            handshake_bound(10, Duration::from_secs(60)),
            Duration::from_secs(15)
        );
        assert_eq!(
            handshake_bound(10, Duration::from_secs(4)),
            Duration::from_secs(4)
        );
        assert_eq!(
            handshake_bound(0, Duration::from_secs(60)),
            Duration::from_secs(6)
        );
    }
}
