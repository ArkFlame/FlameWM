//! Shared helpers for code that runs before, during and after the window manager starts.
//!
//! Every helper here is part of a startup path, so none of them may panic, block without a
//! deadline or abort the process when a file descriptor, stderr or a child is misbehaving. The
//! session binary, the `flamewm` binary and the dependency inventory all use these functions, so
//! there is one bounded-subprocess implementation rather than one per binary.

use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_reactor::pidfd;

/// How long a child may linger after `SIGKILL` before it is abandoned (logged, never waited on).
pub const KILL_REAP_LIMIT: Duration = Duration::from_secs(2);

/// Poll interval for bounded waits. Short enough that a fast child costs almost nothing.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Most bytes kept from one captured stream; the rest is read and dropped.
const MAX_CAPTURE: usize = 1 << 20;

/// `Command::output` with a deadline. The child is killed at `limit` and the call returns a
/// `TimedOut` error. Output is drained on reader threads and collected for at most one extra
/// second after the child exits, because a daemonizing child (gnome-keyring-daemon) can keep the
/// pipes open; whatever was read by then is returned.
pub fn output_bounded(command: &mut Command, limit: Duration) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = drain(child.stdout.take().map(boxed_reader));
    let stderr = drain(child.stderr.take().map(boxed_reader));
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
            Ok(None) => {
                let reaped = reap_after_kill(&mut child, KILL_REAP_LIMIT);
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    format!(
                        "timed out after {}ms{}",
                        limit.as_millis(),
                        if reaped { "" } else { "; child abandoned" }
                    ),
                ));
            }
            Err(error) => {
                reap_after_kill(&mut child, KILL_REAP_LIMIT);
                return Err(error);
            }
        }
    };
    let grace = Duration::from_secs(1);
    Ok(Output {
        status,
        stdout: collect(&stdout, grace),
        stderr: collect(&stderr, grace),
    })
}

fn boxed_reader<R: Read + Send + 'static>(stream: R) -> Box<dyn Read + Send> {
    Box::new(stream)
}

/// Reads a stream on a detached thread and sends each chunk as it arrives, so a caller that stops
/// waiting while the pipe is still open (a daemonizing child) still has everything read so far. Bytes
/// beyond [`MAX_CAPTURE`] are read and discarded so a chatty child never grows memory or blocks on a
/// full pipe. A failed read ends the stream; the receiver disconnects at EOF.
fn drain(stream: Option<Box<dyn Read + Send>>) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    // If the thread cannot be created the receiver reports `Disconnected` and yields no bytes.
    let _ = thread::Builder::new()
        .name("flamewm-drain".to_owned())
        .spawn(move || {
            let Some(mut stream) = stream else { return };
            let mut buffer = [0u8; 8192];
            let mut total = 0usize;
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => {
                        let keep = read.min(MAX_CAPTURE.saturating_sub(total));
                        total += read;
                        if keep > 0 && sender.send(buffer[..keep].to_vec()).is_err() {
                            return;
                        }
                    }
                }
            }
        });
    receiver
}

/// Collects the chunks a [`drain`] thread sends until EOF or `grace` elapses, whichever is first.
fn collect(receiver: &mpsc::Receiver<Vec<u8>>, grace: Duration) -> Vec<u8> {
    let deadline = Instant::now() + grace;
    let mut bytes = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match receiver.recv_timeout(left) {
            Ok(chunk) => bytes.extend_from_slice(&chunk),
            Err(_) => break,
        }
    }
    bytes
}

/// Sends `SIGKILL` and waits at most `limit` for the child to be reaped. Returns `false` when the
/// child is still alive after the limit (for example stuck in uninterruptible sleep). The caller
/// logs that and moves on; the process is never waited on without a deadline.
pub fn reap_after_kill(child: &mut Child, limit: Duration) -> bool {
    let _ = child.kill();
    matches!(wait_bounded(child, limit), Ok(Some(_)))
}

/// Waits for `child` to exit for at most `limit`. `Ok(None)` means it was still running at the
/// deadline; the child is left running for the caller to decide what to do with.
pub fn wait_bounded(child: &mut Child, limit: Duration) -> io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + limit;
    let mut watch: Option<OwnedFd> = None;
    let mut watch_opened = false;
    loop {
        match child.try_wait()? {
            Some(status) => return Ok(Some(status)),
            None if Instant::now() < deadline => {
                // Reaching here means try_wait saw the child still running, so it is unreaped and
                // its pid is ours. The pidfd is opened once, on the first wait.
                if !watch_opened {
                    watch = pidfd::usable(pidfd::open(child.id()));
                    watch_opened = true;
                }
                wait_for_exit(
                    &mut watch,
                    deadline.saturating_duration_since(Instant::now()),
                );
            }
            None => return Ok(None),
        }
    }
}

/// One wait step: sleeps in poll(2) on the pidfd for at most `remaining`, or for `POLL_INTERVAL`
/// when there is no usable pidfd. A poll error drops the pidfd for the rest of the wait.
fn wait_for_exit(watch: &mut Option<OwnedFd>, remaining: Duration) {
    if let Some(fd) = watch.as_ref() {
        match pidfd::wait_readable(fd.as_fd(), remaining) {
            Ok(_) => return,
            Err(_) => *watch = None,
        }
    }
    thread::sleep(POLL_INTERVAL);
}

/// Runs `work` on a helper thread and returns its result, or a `TimedOut` error after `limit`.
/// Used for calls with no deadline of their own (for example an X handshake against a wedged
/// server). A timed-out worker is left behind; it cannot hold the caller.
pub fn run_with_deadline<T, F>(limit: Duration, work: F) -> io::Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("flamewm-deadline".to_owned())
        .spawn(move || {
            let _ = sender.send(work());
        })?;
    receiver.recv_timeout(limit).map_err(|error| match error {
        RecvTimeoutError::Timeout => io::Error::new(
            ErrorKind::TimedOut,
            format!("timed out after {}ms", limit.as_millis()),
        ),
        RecvTimeoutError::Disconnected => {
            io::Error::other("deadline worker ended without a result")
        }
    })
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
    fn output_bounded_returns_output_of_a_fast_command() {
        let output = output_bounded(Command::new("echo").arg("ready"), Duration::from_secs(5))
            .expect("echo runs");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ready");
    }

    #[test]
    fn output_bounded_kills_a_wedged_command_at_the_deadline() {
        let started = Instant::now();
        let error = output_bounded(Command::new("sleep").arg("30"), Duration::from_millis(200))
            .expect_err("sleep outlives the deadline");
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn output_bounded_reports_a_missing_program_as_not_found() {
        let error = output_bounded(
            &mut Command::new("flamewm-definitely-not-installed"),
            Duration::from_secs(5),
        )
        .expect_err("missing program");
        assert_eq!(error.kind(), ErrorKind::NotFound);
    }

    #[test]
    fn output_bounded_with_an_empty_path_reports_not_found_without_panicking() {
        // A cleared environment with PATH="" is what a minimal login can look like. Lookup must
        // fail as an error value, never a panic or a hang.
        let error = output_bounded(
            Command::new("busctl").env_clear().env("PATH", ""),
            Duration::from_secs(5),
        )
        .expect_err("busctl cannot be found with an empty PATH");
        assert_eq!(error.kind(), ErrorKind::NotFound);
    }

    #[test]
    fn wait_bounded_returns_none_for_a_child_still_running() {
        let mut child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        let waited = wait_bounded(&mut child, Duration::from_millis(50)).expect("poll");
        assert!(waited.is_none());
        assert!(reap_after_kill(&mut child, KILL_REAP_LIMIT));
    }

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
}
