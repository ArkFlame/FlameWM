//! Parent-facing supervisor for the standalone quick-control host.
//!
//! Owns a [`std::process::Child`], polls with `try_wait` only (never blocks),
//! bounds restarts, reaps on poll (no zombies), and shuts down idempotently
//! without waiting on the host from the caller's thread.

use std::{
    collections::{BTreeMap, VecDeque},
    io::Read,
    os::unix::io::AsFd,
    process::Child,
    time::{Duration, Instant},
};

use super::protocol::{encode_command, Command, OpenRequest, OpenResult, OpenScope};
use flamewm_api::child_wait;
use flamewm_weather::weather::{WeatherFeed, WeatherLocation};

pub const DEFAULT_MAX_RESTARTS: u32 = 3;

/// How long an OPEN may go unanswered before the host is treated as hung: it is killed,
/// every outstanding OPEN resolves as `HostExited`, and the restart budget applies.
const ACK_TIMEOUT: Duration = Duration::from_secs(3);

/// Immediate write attempts for one `CLOSE2`. A refused write leaves the pipe unchanged, so
/// the retry is safe; a pipe still full after these attempts is retried by the caller later.
const CLOSE_SESSION_ATTEMPTS: u32 = 3;

/// How long the no-thread fallback samples a killed host before dropping it.
const REAP_FALLBACK_GRACE: Duration = Duration::from_millis(250);
const REAP_FALLBACK_POLL: Duration = Duration::from_millis(5);

/// Uptime that makes a host healthy. Its next exit forgives the restarts it used before, and
/// the same quiet time after the last exit refills a spent budget, so a burst of quick exits
/// cannot disable popups until the shell restarts.
const STABLE_RUN: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub enum SupervisorError {
    Io(std::io::Error),
    NotRunning,
    RestartBudgetExhausted,
    WouldBlock,
}

impl core::fmt::Display for SupervisorError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "supervisor i/o: {e}"),
            Self::NotRunning => write!(f, "quick-control host not running"),
            Self::RestartBudgetExhausted => write!(f, "restart budget exhausted"),
            Self::WouldBlock => write!(f, "quick-control host stdin backpressure"),
        }
    }
}

impl std::error::Error for SupervisorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::NotRunning | Self::RestartBudgetExhausted | Self::WouldBlock => None,
        }
    }
}

impl From<std::io::Error> for SupervisorError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Writes as much of `bytes` as a nonblocking pipe takes and returns the count written. Only a
/// `WouldBlock` before any byte went out is an error. Once part of a line is on the wire, the rest
/// must stay queued: `write_all` would lose the count and the next line would fuse onto the stub.
/// Any other failure after a partial write is left for the next poll to report as a host exit.
fn write_available(out: &mut impl std::io::Write, bytes: &[u8]) -> Result<usize, SupervisorError> {
    let mut written = 0;
    while written < bytes.len() {
        match out.write(&bytes[written..]) {
            Ok(0) => {
                return Err(SupervisorError::Io(std::io::Error::from(
                    std::io::ErrorKind::WriteZero,
                )));
            }
            Ok(count) => written += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) if written > 0 => break,
            Err(error) => return Err(classify_write_error(error)),
        }
    }
    Ok(written)
}

/// Pure seam: classify a write failure. `WouldBlock` becomes
/// backpressure (nonfatal); anything else stays an I/O error.
fn classify_write_error(error: std::io::Error) -> SupervisorError {
    if error.kind() == std::io::ErrorKind::WouldBlock {
        SupervisorError::WouldBlock
    } else {
        SupervisorError::Io(error)
    }
}

/// Pure seam: CLOSE/SHUTDOWN swallow `WouldBlock` (best-effort).
fn close_result(result: Result<(), SupervisorError>) -> Result<(), SupervisorError> {
    match result {
        Err(SupervisorError::WouldBlock) => Ok(()),
        other => other,
    }
}

/// Sets `O_NONBLOCK` on one child pipe end; a missing end is `NotRunning`.
fn set_pipe_nonblocking(pipe: Option<&impl AsFd>) -> Result<(), SupervisorError> {
    let fd = pipe.ok_or(SupervisorError::NotRunning)?.as_fd();
    let io = |e: rustix::io::Errno| SupervisorError::Io(e.into());
    let flags = rustix::fs::fcntl_getfl(fd).map_err(io)?;
    rustix::fs::fcntl_setfl(fd, flags | rustix::fs::OFlags::NONBLOCK).map_err(io)?;
    Ok(())
}

fn spawn_host(program: &str) -> Result<Child, SupervisorError> {
    let child = std::process::Command::new(program)
        .arg("--quick-control-host")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    set_pipe_nonblocking(child.stdin.as_ref())?;
    set_pipe_nonblocking(child.stdout.as_ref())?;
    Ok(child)
}

/// Reaps a killed host off the caller's thread.
///
/// `Child::wait` on the UI/teardown thread blocks forever for a host stuck in
/// uninterruptible I/O, so the child moves to a detached thread instead
/// ([`child_wait::reap_on_thread`]). If no thread can start, a short `try_wait`
/// loop runs instead of the unbounded wait this path exists to avoid, and the
/// handle is dropped unreaped if the host stays.
fn reap_host(child: Child) {
    if let Err(mut child) = child_wait::reap_on_thread(child, "flamewm-quick-control-reap".into()) {
        // No thread could be started: sample briefly so a just-killed host is
        // usually reaped, then drop the handle rather than block the caller.
        let deadline = Instant::now() + REAP_FALLBACK_GRACE;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(None) => std::thread::sleep(REAP_FALLBACK_POLL),
                _ => break,
            }
        }
    }
}

/// Last weather location the shell published, preserving the three states an
/// `Option<Option<WeatherLocation>>` used to encode.
#[derive(Debug, Clone, PartialEq)]
enum ReplayableLocation {
    Unset,
    None,
    Some(WeatherLocation),
}

impl ReplayableLocation {
    fn from_option(location: Option<WeatherLocation>) -> Self {
        match location {
            Some(location) => Self::Some(location),
            None => Self::None,
        }
    }
}

pub struct QuickControlSupervisor {
    child: Option<Child>,
    program: String,
    restarts: u32,
    max_restarts: u32,
    shut_down: bool,
    /// Set once the panel is up; the host is spawned on first use, not at shell start.
    armed: bool,
    /// Latest weather feed, replayed to every host spawn so a lazily started host has it before OPEN.
    weather: Option<WeatherFeed>,
    /// Location the shell last published as authoritative. [`ReplayableLocation::Unset`]
    /// means no push was seen yet; [`ReplayableLocation::None`] means the feed carried no
    /// configured location. [`Self::spawn_child`] replays the cache only while it still
    /// names this location, so an OPEN/restart between a settings apply and the next tick
    /// cannot resurrect a pre-change feed; the next push delivers the new one.
    last_replayable_location: ReplayableLocation,
    response_bytes: Vec<u8>,
    open_results: VecDeque<OpenResult>,
    /// Scoped OPENs still waiting for a reply, keyed by sequence, with the instant each was sent.
    awaiting: BTreeMap<u64, Instant>,
    /// Age at which an entry of [`Self::awaiting`] makes the host hung.
    ack_timeout: Duration,
    /// Set once a spawn has been attempted. The first spawn is the lazy start and is free;
    /// every later spawn from [`Self::ensure_child`] is a restart and draws on the budget.
    spawn_attempted: bool,
    /// Set by [`Self::poll`] when it reaps an exited host; cleared by [`Self::take_host_exit`].
    host_exited: bool,
    /// Tail of the line in flight that the stdin pipe has not taken yet. It is finished before any
    /// later line is queued, so the host never reads two lines fused into one.
    outbox: Vec<u8>,
    /// When the current host was spawned. An exit after at least [`Self::stable_run`] is healthy.
    spawned_at: Option<Instant>,
    /// When the last host exit was observed. The restart budget refills once that is
    /// [`Self::stable_run`] old.
    last_exit_at: Option<Instant>,
    /// Uptime that makes a host healthy, and the quiet time that refills a spent budget.
    stable_run: Duration,
}

impl QuickControlSupervisor {
    #[must_use]
    pub fn new(program: String) -> Self {
        Self::with_max_restarts(program, DEFAULT_MAX_RESTARTS)
    }

    #[must_use]
    pub fn with_max_restarts(program: String, max_restarts: u32) -> Self {
        Self {
            child: None,
            program,
            restarts: 0,
            max_restarts,
            shut_down: false,
            armed: false,
            weather: None,
            last_replayable_location: ReplayableLocation::Unset,
            response_bytes: Vec::new(),
            open_results: VecDeque::new(),
            awaiting: BTreeMap::new(),
            ack_timeout: ACK_TIMEOUT,
            spawn_attempted: false,
            host_exited: false,
            outbox: Vec::new(),
            spawned_at: None,
            last_exit_at: None,
            stable_run: STABLE_RUN,
        }
    }

    /// Arms the host after the panel is up. The host process is spawned lazily on the first OPEN,
    /// so an idle desktop runs no helper process. Marks child stdin
    /// `O_NONBLOCK` (rustix) so parent writes never block the shell loop;
    /// a full pipe surfaces as `WouldBlock` backpressure (nonfatal).
    pub fn start_after_panel(&mut self) -> Result<(), SupervisorError> {
        self.shut_down = false;
        self.armed = true;
        Ok(())
    }

    /// Spawns the host and replays the cached weather feed, so the host holds it before OPEN.
    /// The replay is gated on location identity: a cached feed whose location is no longer
    /// the last authoritative one is dropped instead of delivered, and the next push sends it.
    fn spawn_child(&mut self) -> Result<(), SupervisorError> {
        self.spawn_attempted = true;
        // Bytes queued for the previous host's pipe must never reach a fresh host.
        self.outbox.clear();
        let child = spawn_host(&self.program)?;
        self.child = Some(child);
        self.spawned_at = Some(Instant::now());
        if let Some(feed) = self.weather.clone() {
            if self.last_replayable_location
                == ReplayableLocation::from_option(feed.settings.location.clone())
            {
                // A full pipe on a fresh host is nonfatal: the next push resends the cached feed.
                let _ = self.send(&Command::Weather(feed));
            }
        }
        Ok(())
    }

    /// Starts the host for a request when none is running. The first spawn is free; any later
    /// one follows an exit or a hang, so it spends the same restart budget as [`Self::poll`]. A
    /// click after the budget is spent is refused instead of spawning another host.
    fn ensure_child(&mut self) -> Result<(), SupervisorError> {
        if self.child.is_some() || !self.armed || self.shut_down {
            return Ok(());
        }
        if self.spawn_attempted {
            if !self.restart_allowed() {
                return Err(SupervisorError::RestartBudgetExhausted);
            }
            self.restarts += 1;
        }
        self.spawn_child()
    }

    /// Whether one more restart fits the budget. Once the last exit is at least `stable_run`
    /// old, a spent budget refills, so popups recover without a shell restart. While the budget
    /// is still spent, the call refuses and spends nothing.
    fn restart_allowed(&mut self) -> bool {
        let quiet = self
            .last_exit_at
            .is_some_and(|at| at.elapsed() >= self.stable_run);
        if quiet {
            self.restarts = 0;
        }
        self.restarts < self.max_restarts
    }

    /// Records a host exit. A host that ran for at least `stable_run` was healthy, so its exit
    /// forgives the restarts it used before.
    fn note_exit(&mut self) {
        let now = Instant::now();
        let ran_stably = self
            .spawned_at
            .take()
            .is_some_and(|spawned| now.saturating_duration_since(spawned) >= self.stable_run);
        if ran_stably {
            self.restarts = 0;
        }
        self.last_exit_at = Some(now);
    }

    /// Nonblocking write of one encoded line. `WouldBlock` maps to
    /// `SupervisorError::WouldBlock` (nonfatal backpressure), never blocks.
    fn send(&mut self, cmd: &Command) -> Result<(), SupervisorError> {
        let child = self.child.as_mut().ok_or(SupervisorError::NotRunning)?;
        let stdin = child.stdin.as_mut().ok_or(SupervisorError::NotRunning)?;
        if !self.outbox.is_empty() {
            let done = write_available(stdin, &self.outbox)?;
            self.outbox.drain(..done);
            if !self.outbox.is_empty() {
                return Err(SupervisorError::WouldBlock);
            }
        }
        // Encode once: `format!("{line}\n")` copied the encoded line into a
        // second allocation just to append one byte.
        let mut line = encode_command(cmd);
        line.push('\n');
        let done = write_available(stdin, line.as_bytes())?;
        self.outbox.extend_from_slice(&line.as_bytes()[done..]);
        Ok(())
    }

    /// Drops the cached feed so a lazily spawned or restarted host cannot replay a
    /// pre-pick feed. The next `push_weather` repopulates it from the authoritative source.
    pub fn clear_weather(&mut self) {
        self.weather = None;
        self.last_replayable_location = ReplayableLocation::Unset;
    }

    /// The feed cached for replay on the next host spawn, if any. Read-only, so a caller
    /// can detect that the cache predates the current authoritative weather settings
    /// before deciding to [`Self::clear_weather`].
    #[must_use]
    pub fn cached_weather(&self) -> Option<&WeatherFeed> {
        self.weather.as_ref()
    }

    /// Pushes the weather feed to the popup host over the same stdin line channel as OPEN.
    /// `WouldBlock` is nonfatal backpressure; the caller may retry on a later tick.
    pub fn push_weather(&mut self, feed: WeatherFeed) -> Result<(), SupervisorError> {
        // Same `&mut self` as the cache: the authoritative location and the replay
        // cache can never be observed half-updated.
        self.last_replayable_location =
            ReplayableLocation::from_option(feed.settings.location.clone());
        self.weather = Some(feed.clone());
        if self.child.is_none() {
            // Not spawned yet: the cached feed is replayed on spawn.
            return Ok(());
        }
        self.send(&Command::Weather(feed))
    }

    /// Sends one OPEN. No request is retained after a failure: `WouldBlock` is
    /// reported to the caller, which retries with the latest state on a later
    /// turn. Only an accepted write marks its scoped sequence as awaiting a reply.
    pub fn open(&mut self, req: OpenRequest) -> Result<(), SupervisorError> {
        self.ensure_child()?;
        let awaited = req.scope.as_ref().map(|scope| scope.sequence);
        self.send(&Command::Open(req))?;
        if let Some(sequence) = awaited {
            self.awaiting.insert(sequence, Instant::now());
        }
        Ok(())
    }

    pub fn open_scoped(
        &mut self,
        mut req: OpenRequest,
        scope: OpenScope,
    ) -> Result<(), SupervisorError> {
        req.scope = Some(scope);
        self.open(req)
    }

    /// CLOSE/SHUTDOWN are best-effort: `WouldBlock` is swallowed so a stalled
    /// pipe never blocks shutdown paths.
    pub fn close(&mut self) -> Result<(), SupervisorError> {
        close_result(self.send(&Command::Close))
    }

    /// Closes the popup of one lease. Unlike [`Self::close`], `WouldBlock` is not
    /// swallowed: a line that was not written leaves the helper popup open, so the
    /// caller must keep the lease and try again. The line is far below `PIPE_BUF`,
    /// so a refused write wrote no bytes and a retry cannot tear the protocol stream.
    pub fn close_session(&mut self, sequence: u64) -> Result<(), SupervisorError> {
        let mut result = self.send(&Command::CloseSession(sequence));
        for _ in 1..CLOSE_SESSION_ATTEMPTS {
            if !matches!(result, Err(SupervisorError::WouldBlock)) {
                break;
            }
            result = self.send(&Command::CloseSession(sequence));
        }
        result
    }

    fn drain_open_responses(&mut self) -> Result<(), SupervisorError> {
        use std::io::ErrorKind;
        // Only an outstanding OPEN can produce a response. Read nothing while none is pending
        // and no partial line is buffered: this runs on every shell turn, and an idle shell must
        // not pay a helper-pipe read syscall per pointer event.
        if self.awaiting.is_empty() && self.response_bytes.is_empty() {
            return Ok(());
        }
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        let Some(stdout) = child.stdout.as_mut() else {
            return Err(SupervisorError::NotRunning);
        };
        let mut buffer = [0u8; 1024];
        loop {
            match stdout.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    self.response_bytes.extend_from_slice(&buffer[..n]);
                    while let Some(end) = self.response_bytes.iter().position(|byte| *byte == b'\n')
                    {
                        // Parse the line in place: draining it into a fresh Vec first
                        // allocated once per helper reply.
                        let decoded = std::str::from_utf8(&self.response_bytes[..end])
                            .ok()
                            .and_then(|line| OpenResult::decode(line.trim()).ok());
                        self.response_bytes.drain(..=end);
                        if let Some(result) = decoded {
                            if let Some(sequence) = open_result_sequence(result) {
                                self.awaiting.remove(&sequence);
                            }
                            self.open_results.push_back(result);
                        }
                    }
                    if self.response_bytes.len() > super::protocol::MAX_LINE_LEN {
                        self.response_bytes.clear();
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(classify_write_error(error)),
            }
        }
        Ok(())
    }

    /// Read available helper responses without blocking. Child exit resolves
    /// every still outstanding OPEN so callers can release its popup lease.
    pub fn take_open_results(&mut self) -> Result<Vec<OpenResult>, SupervisorError> {
        self.drain_open_responses()?;
        Ok(self.open_results.drain(..).collect())
    }

    /// Non-blocking poll. Reaps an exited child (`try_wait`) and counts one restart while
    /// budget remains; a nonzero exit is not fatal by itself. A host whose scoped OPEN has gone
    /// unanswered for [`Self::ack_timeout`] is hung: it is killed and reaped off-thread, never
    /// waited on here, and treated like an exit. Returns the exit status when the child exited
    /// on its own, and `None` for a host that was killed.
    pub fn poll(&mut self) -> Result<Option<std::process::ExitStatus>, SupervisorError> {
        self.drain_open_responses()?;
        let exited = match self.child.as_mut() {
            None => return Ok(None),
            Some(child) => child.try_wait()?,
        };
        let status = match exited {
            Some(status) => Some(status),
            None if self.ack_overdue() => {
                self.kill_child();
                None
            }
            None => return Ok(None),
        };
        self.host_gone()?;
        Ok(status)
    }

    /// True once any scoped OPEN has been waiting for at least `ack_timeout`. Reads the clock
    /// only while an OPEN is outstanding, so an idle host costs no extra time read per tick.
    fn ack_overdue(&self) -> bool {
        if self.awaiting.is_empty() {
            return false;
        }
        let now = Instant::now();
        self.awaiting
            .values()
            .any(|sent| now.saturating_duration_since(*sent) >= self.ack_timeout)
    }

    /// SIGKILLs the current child and hands the handle to the reaper thread. Never waits, so a
    /// host stuck in uninterruptible I/O cannot block the shell loop.
    fn kill_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            reap_host(child);
        }
    }

    /// Bookkeeping for a host that is gone, whether it exited or was killed for a hang: every
    /// unanswered OPEN resolves as `HostExited` so its lease is released, and then the restart
    /// budget decides whether to respawn.
    fn host_gone(&mut self) -> Result<(), SupervisorError> {
        // A reaped handle is dropped here so no zombie lingers.
        self.child = None;
        self.host_exited = true;
        self.note_exit();
        self.response_bytes.clear();
        self.open_results.extend(
            std::mem::take(&mut self.awaiting)
                .into_keys()
                .map(OpenResult::HostExited),
        );
        if self.shut_down {
            return Ok(());
        }
        if !self.restart_allowed() {
            return Err(SupervisorError::RestartBudgetExhausted);
        }
        self.restarts += 1;
        self.spawn_child()
    }

    /// True once for each host exit that [`Self::poll`] reaped. A presented popup dies with its
    /// host, but `take_open_results` only reports OPENs still unacknowledged, so the caller needs
    /// this signal to release a popup that was already on screen.
    pub fn take_host_exit(&mut self) -> bool {
        std::mem::take(&mut self.host_exited)
    }

    /// Idempotent shutdown: best-effort Shutdown line + kill, then reap on a
    /// detached thread so the caller never waits on the host.
    /// Safe to call repeatedly or when never started.
    pub fn shutdown(&mut self) -> Result<(), SupervisorError> {
        self.shut_down = true;
        if let Some(mut child) = self.child.take() {
            let _ = self.send_to(&mut child, &Command::Shutdown);
            let _ = child.kill();
            reap_host(child);
        }
        Ok(())
    }

    fn send_to(&self, child: &mut Child, cmd: &Command) -> Result<(), SupervisorError> {
        use std::io::Write;
        // Best-effort shutdown path: never block, never fail.
        if let Some(stdin) = child.stdin.as_mut() {
            let mut line = encode_command(cmd);
            line.push('\n');
            let _ = stdin.write_all(line.as_bytes());
        }
        Ok(())
    }

    #[must_use]
    pub fn restart_count(&self) -> u32 {
        self.restarts
    }
}

fn open_result_sequence(result: OpenResult) -> Option<u64> {
    match result {
        OpenResult::Presented(sequence)
        | OpenResult::Refused(sequence)
        | OpenResult::RolledBack(sequence)
        | OpenResult::HostExited(sequence)
        | OpenResult::Closed(sequence) => Some(sequence),
    }
}

impl Drop for QuickControlSupervisor {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quick_controls::protocol::QuickControlKind;
    use flamewm_api::{PanelEdge, Rect};

    /// A pipe that takes `room` bytes and then refuses, the shape of a full nonblocking stdin.
    struct RoomPipe {
        taken: Vec<u8>,
        room: usize,
    }

    impl std::io::Write for RoomPipe {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.room == 0 {
                return Err(std::io::ErrorKind::WouldBlock.into());
            }
            let count = buf.len().min(self.room);
            self.room -= count;
            self.taken.extend_from_slice(&buf[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn partial_line_reports_only_the_bytes_the_pipe_took() {
        let mut pipe = RoomPipe {
            taken: Vec::new(),
            room: 5,
        };
        let written =
            write_available(&mut pipe, b"OPEN {x}\n").expect("a partial write is not an error");
        assert_eq!(written, 5);
        assert_eq!(pipe.taken, b"OPEN ");
    }

    #[test]
    fn full_pipe_before_any_byte_is_wouldblock_with_nothing_taken() {
        let mut pipe = RoomPipe {
            taken: Vec::new(),
            room: 0,
        };
        assert!(matches!(
            write_available(&mut pipe, b"OPEN\n"),
            Err(SupervisorError::WouldBlock)
        ));
        assert_eq!(pipe.taken.len(), 0);
    }

    fn req() -> OpenRequest {
        OpenRequest {
            kind: QuickControlKind::Audio,
            anchor: Rect::new(0, 0, 10, 10),
            work_area: Rect::new(0, 0, 100, 100),
            panel_edge: PanelEdge::Bottom,
            dock: None,
            scope: None,
            scale_percent: None,
        }
    }

    #[test]
    fn helper_death_resolves_unacknowledged_scoped_open() {
        use flamewm_api::OutputId;
        let mut sup = QuickControlSupervisor::with_max_restarts("false".to_owned(), 0);
        let child = std::process::Command::new("sh")
            .args(["-c", "IFS= read -r _; exit 0"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn helper fixture");
        set_pipe_nonblocking(child.stdin.as_ref()).expect("nonblocking stdin");
        set_pipe_nonblocking(child.stdout.as_ref()).expect("nonblocking stdout");
        sup.child = Some(child);
        let sequence = 55;
        sup.open_scoped(
            req(),
            OpenScope {
                output: OutputId::new("A"),
                topology_generation: 3,
                sequence,
            },
        )
        .expect("send scoped open");
        let mut exited = false;
        for _ in 0..100 {
            match sup.poll() {
                Ok(Some(_)) | Err(SupervisorError::RestartBudgetExhausted) => {
                    exited = true;
                    break;
                }
                Ok(None) => {}
                Err(error) => panic!("poll helper: {error}"),
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(exited, "helper fixture should exit after receiving OPEN");
        assert_eq!(
            sup.take_open_results().expect("drain helper outcomes"),
            vec![OpenResult::HostExited(sequence)]
        );
        assert!(sup.take_host_exit(), "the exit is reported once");
        assert!(
            !sup.take_host_exit(),
            "the exit signal clears after it is taken"
        );
        sup.shutdown().expect("shutdown restarted child");
    }

    #[test]
    fn host_exit_is_reported_even_without_an_unacknowledged_open() {
        // No OPEN outstanding: a presented popup has no awaiting sequence, so only the exit flag
        // tells the shell that its popup died with the host.
        let mut sup = QuickControlSupervisor::with_max_restarts("false".to_owned(), 0);
        sup.start_after_panel().expect("arm");
        sup.ensure_child().expect("spawn false");
        let mut exited = false;
        for _ in 0..100 {
            if sup.poll().is_err() || sup.restart_count() > 0 {
                exited = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(exited, "fixture host should exit");
        assert!(sup.take_host_exit());
        assert_eq!(sup.take_open_results().expect("drain").len(), 0);
        sup.shutdown().expect("shutdown");
    }

    #[test]
    fn fake_child_nonzero_exit_is_nonfatal() {
        // `false` exits 1 immediately: poll reaps it and restarts.
        let mut sup = QuickControlSupervisor::with_max_restarts("false".to_owned(), 5);
        sup.start_after_panel().expect("arm");
        sup.ensure_child().expect("spawn false");
        // Wait briefly for the trivial child to exit.
        for _ in 0..50 {
            if sup.poll().is_ok() && sup.restart_count() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(sup.restart_count() > 0, "expected a restart after exit 1");
        sup.shutdown().expect("shutdown");
    }

    #[test]
    fn restart_budget_is_bounded() {
        let mut sup = QuickControlSupervisor::with_max_restarts("false".to_owned(), 1);
        sup.start_after_panel().expect("arm");
        sup.ensure_child().expect("spawn");
        let mut exhausted = false;
        for _ in 0..400 {
            match sup.poll() {
                Err(SupervisorError::RestartBudgetExhausted) => {
                    exhausted = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(exhausted, "expected bounded restart budget to exhaust");
        assert!(sup.restart_count() <= 1);
    }

    #[test]
    fn spent_budget_refills_after_quiet_time_and_stable_run_forgives_restarts() {
        let mut sup = QuickControlSupervisor::with_max_restarts("false".to_owned(), 1);
        sup.restarts = 1;
        sup.last_exit_at = Some(Instant::now());
        sup.stable_run = Duration::from_secs(3600);
        assert!(
            !sup.restart_allowed(),
            "a recent exit keeps the spent budget"
        );
        assert_eq!(sup.restart_count(), 1, "a refused check spends nothing");
        sup.stable_run = Duration::ZERO;
        assert!(sup.restart_allowed(), "quiet time refills the budget");
        assert_eq!(sup.restart_count(), 0);

        sup.restarts = 1;
        sup.spawned_at = Some(Instant::now());
        sup.stable_run = Duration::from_secs(3600);
        sup.note_exit();
        assert_eq!(sup.restart_count(), 1, "a short run keeps its restart");
        sup.spawned_at = Some(Instant::now());
        sup.stable_run = Duration::ZERO;
        sup.note_exit();
        assert_eq!(
            sup.restart_count(),
            0,
            "a stable run forgives earlier restarts"
        );
        assert!(sup.spawned_at.is_none(), "the run is counted once");
    }

    #[test]
    fn shutdown_is_idempotent_and_open_after_shutdown_fails_cleanly() {
        let mut sup = QuickControlSupervisor::new("false".to_owned());
        // Never started: still Ok.
        sup.shutdown().expect("first shutdown");
        sup.shutdown().expect("second shutdown");
        assert!(matches!(sup.open(req()), Err(SupervisorError::NotRunning)));
        assert!(matches!(sup.poll(), Ok(None)));
    }

    /// Supervisor whose child is `sleep 30`: holds the stdin read end open
    /// without draining, so writes hit backpressure.
    fn stalled_supervisor() -> QuickControlSupervisor {
        let mut sup = QuickControlSupervisor::new("sleep".to_owned());
        let child = std::process::Command::new("sleep")
            .arg("30")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("spawn sleep");
        set_pipe_nonblocking(child.stdin.as_ref()).expect("nonblocking stdin");
        sup.child = Some(child);
        sup
    }

    #[test]
    fn full_stdin_pipe_is_nonblocking_wouldblock_immediate() {
        use std::io::Write;
        // Writes must return WouldBlock instead of blocking the parent.
        let mut sup = stalled_supervisor();
        let stdin = sup.child.as_mut().unwrap().stdin.as_mut().unwrap();
        // Fill the pipe until the kernel refuses; must stay nonblocking.
        let start = std::time::Instant::now();
        let chunk = vec![0u8; 65_536];
        let mut saw_wouldblock = false;
        for _ in 0..256 {
            match stdin.write(&chunk) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    saw_wouldblock = true;
                    break;
                }
                Err(e) => panic!("unexpected write error: {e}"),
            }
            if start.elapsed() > std::time::Duration::from_secs(5) {
                break;
            }
        }
        assert!(saw_wouldblock, "expected pipe to exert backpressure");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "write must be immediate, not blocked"
        );
        // A new OPEN after the stall is still nonblocking (WouldBlock, not hang).
        let open_start = std::time::Instant::now();
        let result = sup.open(req());
        assert!(matches!(result, Err(SupervisorError::WouldBlock)));
        assert!(open_start.elapsed() < std::time::Duration::from_secs(2));
        // CLOSE/SHUTDOWN lines are best-effort: WouldBlock swallowed.
        assert!(sup.close().is_ok());
        sup.shutdown().expect("shutdown");
    }

    #[test]
    fn open_after_stall_stays_nonblocking() {
        use std::io::Write;
        // Direct WouldBlock mapping: a second OPEN after backpressure
        // returns immediately rather than blocking the shell loop.
        let mut sup = stalled_supervisor();
        let chunk = vec![0u8; 65_536];
        for _ in 0..256 {
            let stdin = sup.child.as_mut().unwrap().stdin.as_mut().unwrap();
            if stdin.write(&chunk).is_err() {
                break;
            }
        }
        let start = std::time::Instant::now();
        let _ = sup.open(req());
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        sup.shutdown().expect("shutdown");
    }

    #[test]
    fn close_session_reports_wouldblock_so_the_lease_is_kept() {
        use std::io::Write;
        // A scoped close that cannot be written must surface as backpressure: the caller
        // keeps the lease and the popup state, instead of believing the helper closed.
        let mut sup = stalled_supervisor();
        let chunk = vec![0u8; 65_536];
        for _ in 0..256 {
            let stdin = sup.child.as_mut().unwrap().stdin.as_mut().unwrap();
            if stdin.write(&chunk).is_err() {
                break;
            }
        }
        assert!(matches!(
            sup.close_session(7),
            Err(SupervisorError::WouldBlock)
        ));
        // Plain CLOSE stays best-effort for shutdown paths.
        assert!(sup.close().is_ok());
        sup.shutdown().expect("shutdown");
    }

    #[test]
    fn pure_seams_cover_backpressure_coalesce_best_effort() {
        // classify_write_error: WouldBlock is nonfatal backpressure.
        let wb = classify_write_error(std::io::Error::from(std::io::ErrorKind::WouldBlock));
        assert!(matches!(wb, SupervisorError::WouldBlock));
        let io = classify_write_error(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        assert!(matches!(io, SupervisorError::Io(_)));
        // close_result: WouldBlock swallowed, real I/O still fatal.
        assert!(close_result(Err(SupervisorError::WouldBlock)).is_ok());
        assert!(close_result(Ok(())).is_ok());
    }

    fn scope(sequence: u64) -> OpenScope {
        OpenScope {
            output: flamewm_api::OutputId::new("A"),
            topology_generation: 3,
            sequence,
        }
    }

    /// A host that reads nothing and never answers: stdin and stdout are piped and nonblocking,
    /// so an OPEN is accepted and then never acknowledged.
    fn silent_host() -> Child {
        let child = std::process::Command::new("sleep")
            .arg("30")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn silent host");
        set_pipe_nonblocking(child.stdin.as_ref()).expect("nonblocking stdin");
        set_pipe_nonblocking(child.stdout.as_ref()).expect("nonblocking stdout");
        child
    }

    #[test]
    fn unanswered_open_times_out_releases_lease_and_kills_host() {
        let mut sup = QuickControlSupervisor::with_max_restarts("false".to_owned(), 0);
        sup.child = Some(silent_host());
        let sequence = 77;
        sup.open_scoped(req(), scope(sequence))
            .expect("send scoped open");
        // Inside the ack window the host is left alone and nothing is reported.
        sup.ack_timeout = Duration::from_secs(3600);
        assert!(matches!(sup.poll(), Ok(None)));
        assert!(
            sup.child.is_some(),
            "host is not killed before the ack timeout"
        );
        assert_eq!(sup.take_open_results().expect("drain").len(), 0);
        // Past the deadline the host is killed and the OPEN resolves as HostExited.
        sup.ack_timeout = Duration::ZERO;
        assert!(
            matches!(sup.poll(), Err(SupervisorError::RestartBudgetExhausted)),
            "a hung host spends the restart budget like an exit"
        );
        assert!(sup.child.is_none(), "hung host handle is released");
        assert_eq!(
            sup.take_open_results().expect("drain timed-out outcome"),
            vec![OpenResult::HostExited(sequence)]
        );
        assert!(sup.take_host_exit(), "the hang is reported as a host exit");
        assert!(
            sup.awaiting.is_empty(),
            "no OPEN stays awaiting after a hang"
        );
        sup.shutdown().expect("shutdown");
    }

    #[test]
    fn click_respawn_spends_the_restart_budget_and_refuses_past_it() {
        // max 1: the first spawn is free; the first exit respawns (budget 1/1); the next
        // exit exhausts the budget, and a click must not spawn past it.
        let mut sup = QuickControlSupervisor::with_max_restarts("false".to_owned(), 1);
        sup.start_after_panel().expect("arm");
        sup.ensure_child().expect("first spawn is free");
        let mut exhausted = false;
        for _ in 0..400 {
            match sup.poll() {
                Err(SupervisorError::RestartBudgetExhausted) => {
                    exhausted = true;
                    break;
                }
                Ok(_) => {}
                Err(error) => panic!("poll helper: {error}"),
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(exhausted, "expected the restart budget to exhaust");
        assert_eq!(sup.restart_count(), 1);
        assert!(sup.child.is_none());
        for _ in 0..3 {
            assert!(matches!(
                sup.open(req()),
                Err(SupervisorError::RestartBudgetExhausted)
            ));
        }
        assert!(
            sup.child.is_none(),
            "clicks must not respawn past the budget"
        );
        assert_eq!(sup.restart_count(), 1, "refused clicks spend no budget");
        sup.shutdown().expect("shutdown");
    }

    #[test]
    fn click_respawn_is_refused_once_budget_is_zero() {
        let mut sup = QuickControlSupervisor::with_max_restarts("false".to_owned(), 0);
        sup.start_after_panel().expect("arm");
        sup.ensure_child().expect("first spawn is free");
        let mut exhausted = false;
        for _ in 0..400 {
            if matches!(sup.poll(), Err(SupervisorError::RestartBudgetExhausted)) {
                exhausted = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            exhausted,
            "expected the exited host to exhaust a zero budget"
        );
        assert!(matches!(
            sup.open(req()),
            Err(SupervisorError::RestartBudgetExhausted)
        ));
        assert!(sup.child.is_none());
        assert_eq!(sup.restart_count(), 0);
        sup.shutdown().expect("shutdown");
    }
}
