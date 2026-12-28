//! Bounded child processes: every wait has a deadline, and a child that outlives its deadline is
//! killed and reaped rather than left running.
//!
//! The window managers and the session binary run commands on startup and control paths that must
//! never hang. This is the one implementation of that policy; callers choose the deadline, never the
//! timeout behaviour.

use std::io::{self, ErrorKind, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use flamewm_reactor::pidfd;
use rustix::process::{Pid, Signal, kill_process_group};

/// How long a child may linger after `SIGKILL` before it is abandoned (logged, never waited on).
pub const KILL_REAP_LIMIT: Duration = Duration::from_secs(2);

/// Poll interval for bounded waits when no pidfd is available. Short enough that a fast child costs
/// almost nothing.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Most bytes kept from one captured stream; the rest is read and dropped.
const MAX_CAPTURE: usize = 1 << 20;

/// Time allowed, after the child exits, to collect output from both pipes combined.
const OUTPUT_GRACE: Duration = Duration::from_secs(1);

/// `Command::output` with a deadline. The child runs in its own process group; at `limit` that
/// group is killed, so grandchildren that inherited the pipes die too, and the call returns a
/// `TimedOut` error. Output is drained on reader threads and collected for at most one extra
/// second after the child exits, because a daemonizing child (gnome-keyring-daemon) can keep the
/// pipes open; whatever was read by then is returned. Such a daemon is left running after a
/// normal exit, since it has not outlived the deadline.
///
/// # Errors
/// Returns the spawn error, the wait error, or `TimedOut` when the child outlives `limit`.
pub fn output_bounded(command: &mut Command, limit: Duration) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let stdout = drain(child.stdout.take().map(boxed_reader));
    let stderr = drain(child.stderr.take().map(boxed_reader));
    let status = match wait_bounded(&mut child, limit) {
        Ok(Some(status)) => status,
        Ok(None) => {
            let reaped = kill_group_and_reap(&mut child);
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
    };
    // One deadline shared by both streams: they are collected in series, so separate grace periods
    // would let a daemonizing child that holds both pipes cost twice the grace.
    let deadline = Instant::now() + OUTPUT_GRACE;
    Ok(Output {
        status,
        stdout: collect(&stdout, deadline),
        stderr: collect(&stderr, deadline),
    })
}

/// Kills the process group of a still-running child spawned with `process_group(0)`, then reaps
/// the child. The group is signalled before the child is reaped: while the group exists its id stays
/// reserved, so the signal cannot reach a reused pid. Returns [`reap_after_kill`]'s result.
fn kill_group_and_reap(child: &mut Child) -> bool {
    let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
    reap_after_kill(child, KILL_REAP_LIMIT)
}

fn boxed_reader<R: Read + Send + 'static>(stream: R) -> Box<dyn Read + Send> {
    Box::new(stream)
}

/// Reads a stream on a detached thread and sends each chunk as it arrives, so a caller that stops
/// waiting while the pipe is still open (a daemonizing child) still has everything read so far. Bytes
/// beyond [`MAX_CAPTURE`] are read and discarded so a chatty child never grows memory or blocks on a
/// full pipe. A read interrupted by a signal is retried, since pipe reads are not restarted by std.
/// Any other failed read ends the stream; the receiver disconnects at EOF.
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
                    Ok(0) => return,
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(_) => return,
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

/// Collects the chunks a [`drain`] thread sends until EOF or `deadline` passes, whichever is first.
/// Chunks already queued when the deadline has passed are still taken, without waiting, so a stream
/// that finished early does not lose its output to a deadline spent on the other stream.
fn collect(receiver: &mpsc::Receiver<Vec<u8>>, deadline: Instant) -> Vec<u8> {
    let mut bytes = Vec::new();
    loop {
        // Both arms yield `Option` because `recv_timeout` and `try_recv` use different error types.
        let next = match deadline.checked_duration_since(Instant::now()) {
            Some(left) => receiver.recv_timeout(left).ok(),
            None => receiver.try_recv().ok(),
        };
        match next {
            Some(chunk) => bytes.extend_from_slice(&chunk),
            None => break,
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
/// deadline; the child is left running for the caller to decide what to do with (usually
/// [`reap_after_kill`]).
///
/// # Errors
/// Returns the error from `try_wait`.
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

    /// Fails once with `Interrupted`, the way a pipe read broken by a signal does, then yields
    /// `payload` and EOF.
    struct InterruptedOnce {
        interrupted: bool,
        payload: &'static [u8],
    }

    impl Read for InterruptedOnce {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(io::Error::from(ErrorKind::Interrupted));
            }
            let count = self.payload.len().min(buf.len());
            buf[..count].copy_from_slice(&self.payload[..count]);
            self.payload = &self.payload[count..];
            Ok(count)
        }
    }

    #[test]
    fn drain_keeps_reading_after_an_interrupted_read() {
        let stream: Box<dyn Read + Send> = Box::new(InterruptedOnce {
            interrupted: false,
            payload: b"kept",
        });
        let receiver = drain(Some(stream));
        let bytes = collect(&receiver, Instant::now() + Duration::from_secs(5));
        assert_eq!(bytes, b"kept".to_vec());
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
        assert!(
            child.try_wait().expect("reaped").is_some(),
            "child must be reaped"
        );
    }

    #[test]
    fn wait_bounded_returns_the_status_of_a_fast_child() {
        let mut child = Command::new("true").spawn().expect("spawn true");
        let status = wait_bounded(&mut child, Duration::from_secs(5))
            .expect("poll")
            .expect("true exits in time");
        assert!(status.success());
    }

    #[test]
    fn output_bounded_caps_capture_and_still_lets_a_chatty_child_exit() {
        // Four times the cap: only MAX_CAPTURE is kept, and the rest is drained so `head` finishes.
        let output = output_bounded(
            Command::new("head").args(["-c", "4194304", "/dev/zero"]),
            Duration::from_secs(10),
        )
        .expect("head exits once its output is drained");
        assert!(output.status.success());
        assert_eq!(output.stdout.len(), MAX_CAPTURE);
    }

    #[test]
    fn output_bounded_gives_the_child_no_stdin() {
        // With an inherited stdin `cat` would block until the deadline instead of exiting empty.
        let output = output_bounded(&mut Command::new("cat"), Duration::from_secs(5))
            .expect("cat sees end of input");
        assert!(output.status.success());
        assert_eq!(output.stdout, [] as [u8; 0]);
    }

    #[test]
    fn output_bounded_shares_one_grace_between_both_pipes() {
        // The background `sleep` inherits both pipes and outlives the shell, like a daemonizing
        // child. Collecting the streams with separate graces would take about two seconds.
        let started = Instant::now();
        let output = output_bounded(
            Command::new("sh").args(["-c", "sleep 3 & echo out; echo err >&2"]),
            Duration::from_secs(10),
        )
        .expect("sh exits once its output is collected");
        let elapsed = started.elapsed();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "out\n");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "err\n");
        assert!(elapsed < Duration::from_millis(1900), "took {elapsed:?}");
    }
}
