//! Shared helpers for code that runs before, during and after the window manager starts.
//!
//! Every helper here is part of a startup path, so none of them may panic, block without a
//! deadline or abort the process when a file descriptor, stderr or a child is misbehaving. The
//! session binary, the `flamewm` binary and the dependency inventory all use these functions, so
//! there is one bounded-subprocess implementation rather than one per binary.

use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::net::{Shutdown, shutdown};
use x11rb::reexports::x11rb_protocol::parse_display::parse_display;
use x11rb::reexports::x11rb_protocol::xauth::get_auth;
use x11rb::rust_connection::{DefaultStream, RustConnection};

// The bounded-subprocess implementation is owned by `flamewm-platform`, which the Wayland
// compositor shares. Re-exported here so existing callers keep their paths.
pub use flamewm_platform::subprocess::{
    KILL_REAP_LIMIT, output_bounded, reap_after_kill, wait_bounded,
};

/// Runs `work` on a helper thread and returns its result, or a `TimedOut` error after `limit`.
/// Used for calls with no deadline of their own (for example an X handshake against a wedged
/// server). A timed-out worker is left behind; it cannot hold the caller. Work that owns a socket
/// should use [`run_with_socket_deadline`], which also wakes the worker on timeout.
pub fn run_with_deadline<T, F>(limit: Duration, work: F) -> io::Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    run_with_socket_deadline(limit, move |_| work())
}

/// [`run_with_deadline`] for work that blocks on a socket. The worker publishes that socket through
/// the handle it receives. On timeout the socket is shut down, so the worker's blocked read or write
/// fails and its thread ends, instead of keeping the connection open for the rest of the session.
pub fn run_with_socket_deadline<T, F>(limit: Duration, work: F) -> io::Result<T>
where
    T: Send + 'static,
    F: FnOnce(Arc<DeadlineSocket>) -> T + Send + 'static,
{
    let socket = Arc::new(DeadlineSocket::default());
    let worker_socket = Arc::clone(&socket);
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("flamewm-deadline".to_owned())
        .spawn(move || {
            let _ = sender.send(work(worker_socket));
        })?;
    match receiver.recv_timeout(limit) {
        Ok(value) => Ok(value),
        Err(RecvTimeoutError::Timeout) => {
            socket.cancel();
            Err(io::Error::new(
                ErrorKind::TimedOut,
                format!("timed out after {}ms", limit.as_millis()),
            ))
        }
        Err(RecvTimeoutError::Disconnected) => {
            Err(io::Error::other("deadline worker ended without a result"))
        }
    }
}

/// The socket a deadline worker is blocked on. The worker publishes it with [`attach`](Self::attach);
/// a caller that gave up calls [`cancel`](Self::cancel), which shuts the socket down.
#[derive(Debug, Default)]
pub struct DeadlineSocket {
    state: Mutex<SocketState>,
}

#[derive(Debug, Default)]
struct SocketState {
    /// A duplicate of the worker's socket. Owning it keeps the descriptor number valid for the
    /// shutdown, even after the worker has closed its own copy.
    socket: Option<OwnedFd>,
    /// Set by `cancel`, so a socket attached after the caller gave up is shut down at once.
    cancelled: bool,
}

impl DeadlineSocket {
    /// Publishes the worker's socket. Fails only if the descriptor cannot be duplicated.
    pub fn attach(&self, socket: BorrowedFd<'_>) -> io::Result<()> {
        let duplicate = socket.try_clone_to_owned()?;
        let mut state = self.lock();
        if state.cancelled {
            let _ = shutdown(&duplicate, Shutdown::Both);
        }
        state.socket = Some(duplicate);
        Ok(())
    }

    /// Shuts the published socket down, if there is one, and marks the handle cancelled.
    pub fn cancel(&self) {
        let mut state = self.lock();
        state.cancelled = true;
        if let Some(socket) = &state.socket {
            let _ = shutdown(socket, Shutdown::Both);
        }
    }

    fn lock(&self) -> MutexGuard<'_, SocketState> {
        // The state is plain fields written whole, so a lock poisoned by a panic is still valid.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Connects to the X server named by `$DISPLAY`, as `x11rb::connect(None)` does, but publishes the
/// socket to `socket` before the setup handshake. x11rb's own connect runs the handshake inside the
/// call, so a wedged server would otherwise block with no socket to wake.
///
/// The steps mirror `RustConnection::connect`: the first address that accepts a stream is used, with
/// its Xauthority entry, and the last connect error is returned when none does.
///
/// A `connect` that blocks before any stream exists has no socket to wake, so the caller stops
/// waiting at its deadline and this call is left behind. When that connect returns late, `attach`
/// shuts the new stream down at once, so the setup request is never sent.
pub fn connect_x_server(socket: &DeadlineSocket) -> Result<(RustConnection, usize), String> {
    let parsed = parse_display(None).map_err(|error| error.to_string())?;
    let screen = usize::from(parsed.screen);
    let mut last_error = String::from("no address for the X display");
    for address in parsed.connect_instruction() {
        match DefaultStream::connect(&address) {
            Ok((stream, (family, peer))) => {
                socket
                    .attach(stream.as_fd())
                    .map_err(|error| error.to_string())?;
                // Auth lookup errors are ignored, as in x11rb: the connection is tried without auth.
                let (auth_name, auth_data) = get_auth(family, &peer, parsed.display)
                    .unwrap_or(None)
                    .unwrap_or_else(|| (Vec::new(), Vec::new()));
                return RustConnection::connect_to_stream_with_auth_info(
                    stream, screen, auth_name, auth_data,
                )
                .map(|connection| (connection, screen))
                .map_err(|error| error.to_string());
            }
            Err(error) => last_error = error.to_string(),
        }
    }
    Err(last_error)
}

/// Calls `attempt` until it succeeds or `budget` is spent, sleeping `pause` between tries (never
/// past the budget). For a server that is still starting, a refused socket, a socket that is not
/// listening yet and a slow handshake all mean "not ready yet", so one failed attempt is not a
/// verdict. A first attempt that succeeds costs nothing extra. On give-up the error keeps the last
/// attempt's message and adds the attempt count and the time spent.
pub fn retry_until_ready<T>(
    budget: Duration,
    pause: Duration,
    mut attempt: impl FnMut() -> Result<T, String>,
) -> Result<T, String> {
    let started = Instant::now();
    let mut attempts = 0_u32;
    loop {
        attempts += 1;
        let error = match attempt() {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let elapsed = started.elapsed();
        if elapsed >= budget {
            return Err(format!(
                "{error}; gave up after {attempts} attempts over {}ms",
                elapsed.as_millis()
            ));
        }
        thread::sleep(pause.min(budget.saturating_sub(elapsed)));
    }
}

/// Writes one line to stderr. A closed or broken stderr (the display manager went away) is not an
/// error the session can act on, and `eprintln!` would panic on it; this never panics.
pub fn say(line: &str) {
    let mut stderr = io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
}

/// The single last-gasp line written before a panic aborts the process. Newlines in the panic
/// message are flattened so one panic is always one greppable log line.
#[must_use]
pub fn last_gasp_line(component: &str, pid: u32, panic_text: &str) -> String {
    format!(
        "{component}: LAST GASP pid={pid}: {}",
        panic_text.replace('\n', " | ")
    )
}

/// Appends one line to `path`, creating it if needed. Every error is ignored: this runs inside a
/// panic hook, where a second failure must not turn into a different abort.
pub fn append_line(path: &Path, line: &str) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

/// Wraps the current panic hook so every panic first writes a last-gasp line to stderr and to each
/// of `log_paths`, then runs the previous hook (which records the typed failure record). Install
/// it after `flamewm_session_core::diagnostics::install_panic_hook`, so this line comes first.
pub fn install_last_gasp_hook(component: &'static str, log_paths: Vec<PathBuf>) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let line = last_gasp_line(component, std::process::id(), &info.to_string());
        say(&line);
        for path in &log_paths {
            append_line(path, &line);
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_with_deadline_returns_the_value_in_time() {
        let value = run_with_deadline(Duration::from_secs(5), || 7_u32).expect("in time");
        assert_eq!(value, 7);
    }

    #[test]
    fn run_with_deadline_times_out_on_a_wedged_call() {
        let error = run_with_deadline(Duration::from_millis(50), || {
            thread::sleep(Duration::from_secs(30));
            0_u32
        })
        .expect_err("worker outlives the deadline");
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }

    #[test]
    fn retry_until_ready_returns_the_first_success() {
        let mut calls = 0_u32;
        let value = retry_until_ready(Duration::from_secs(5), Duration::ZERO, || {
            calls += 1;
            if calls < 3 {
                Err("still starting".to_owned())
            } else {
                Ok(calls)
            }
        })
        .expect("server answers on the third attempt");
        assert_eq!(value, 3);
    }

    #[test]
    fn retry_until_ready_gives_up_after_the_budget_with_the_last_error() {
        let error =
            retry_until_ready::<()>(Duration::ZERO, Duration::ZERO, || Err("refused".to_owned()))
                .expect_err("budget is already spent");
        assert!(
            error.starts_with("refused; gave up after 1 attempts over "),
            "{error}"
        );
    }

    #[test]
    fn last_gasp_line_is_one_line_and_names_the_component() {
        let line = last_gasp_line("flamewm-session", 42, "boom\nsecond line");
        assert_eq!(
            line,
            "flamewm-session: LAST GASP pid=42: boom | second line"
        );
        assert!(!line.contains('\n'));
    }

    #[test]
    fn append_line_into_a_missing_directory_is_ignored() {
        // Read-only or missing state directories must not panic the hook that calls this.
        append_line(
            Path::new("/nonexistent-flamewm-dir/cannot/exist/log.txt"),
            "line",
        );
    }

    #[test]
    fn cancel_shuts_a_published_socket_down() {
        // The peer never writes, so only the shutdown can end this read.
        let (client, _peer) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let socket = DeadlineSocket::default();
        socket.attach(client.as_fd()).expect("attach");
        socket.cancel();
        let mut byte = [0_u8; 1];
        assert_eq!(
            std::io::Read::read(&mut &client, &mut byte).expect("read after shutdown"),
            0
        );
    }

    #[test]
    fn socket_attached_after_cancel_is_shut_down_at_once() {
        let (client, _peer) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let socket = DeadlineSocket::default();
        socket.cancel();
        socket.attach(client.as_fd()).expect("attach");
        let mut byte = [0_u8; 1];
        assert_eq!(
            std::io::Read::read(&mut &client, &mut byte).expect("read after shutdown"),
            0
        );
    }

    #[test]
    fn timed_out_socket_worker_is_woken_and_ends_within_200ms() {
        // The peer stays silent, like a wedged X server during the handshake.
        let (client, _silent_peer) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let (done_sender, done_receiver) = mpsc::channel();
        let error = run_with_socket_deadline(Duration::from_millis(50), move |socket| {
            socket.attach(client.as_fd()).expect("attach");
            let mut byte = [0_u8; 1];
            let _ = std::io::Read::read(&mut &client, &mut byte);
            let _ = done_sender.send(());
        })
        .expect_err("worker is still blocked at the deadline");
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        done_receiver
            .recv_timeout(Duration::from_millis(200))
            .expect("worker ends once its socket is shut down");
    }
}
