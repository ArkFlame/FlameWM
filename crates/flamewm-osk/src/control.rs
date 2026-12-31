//! One instance per session, and the control socket that toggles it.
//!
//! The first launch takes an exclusive `flock` on `$XDG_RUNTIME_DIR/flamewm-osk.lock` and listens on
//! `flamewm-osk.sock` beside it. A later launch finds the lock taken and sends its command to that
//! socket, so starting the keyboard from the Start menu again hides it, and the same command works
//! from a script or a taskbar item.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::io::Errno;

const LOCK_NAME: &str = "flamewm-osk.lock";
const SOCKET_NAME: &str = "flamewm-osk.sock";
/// How long a client may take to send its line before it is dropped.
const READ_TIMEOUT: Duration = Duration::from_millis(200);
/// How long the listener is left unpolled after `accept` runs out of descriptors. Pending clients
/// close at their own deadline, which frees descriptors, so a short pause is enough.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);
/// How often the loop looks at clients that have not finished sending their line.
pub const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Most connections taken from the listener in one readiness callback.
const MAX_ACCEPTS: usize = 16;
/// Longest line that can be a command. Anything longer is dropped.
const MAX_LINE: usize = 64;
/// How often `send` retries while the owner has taken the lock but not yet bound the socket.
const CONNECT_ATTEMPTS: u32 = 20;
const CONNECT_RETRY: Duration = Duration::from_millis(25);

/// A request to the running keyboard. The wire form is one word and a newline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Show the keyboard if hidden, hide it if shown.
    Toggle,
    Show,
    Hide,
    /// Exit the keyboard.
    Quit,
}

impl Command {
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim() {
            "toggle" => Some(Self::Toggle),
            "show" => Some(Self::Show),
            "hide" => Some(Self::Hide),
            "quit" => Some(Self::Quit),
            _ => None,
        }
    }

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Toggle => "toggle",
            Self::Show => "show",
            Self::Hide => "hide",
            Self::Quit => "quit",
        }
    }
}

/// The directory for the lock and the socket: `XDG_RUNTIME_DIR`, private to the user.
#[must_use]
pub fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Outcome of claiming the single instance.
pub enum Claim {
    /// This process owns the keyboard. Keep `lock` open for the whole run; it is the claim.
    Owner {
        lock: File,
        listener: UnixListener,
        socket: SocketFile,
    },
    /// Another instance was running and has received the command.
    Forwarded,
    /// Nothing is running and the command was `hide` or `quit`, so there is nothing to do.
    Idle,
}

/// The control socket's file, removed when its owner exits. The owner keeps it declared after the
/// lock, so it is removed while the claim is still held and never after a successor has bound it.
pub struct SocketFile(PathBuf);

impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Takes the instance lock. If another instance holds it, sends `command` to that instance instead.
pub fn claim(dir: &Path, command: Command) -> io::Result<Claim> {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_NAME))?;
    match rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {
            if matches!(command, Command::Hide | Command::Quit) {
                // Nothing is running, so do not bind a socket that would be left behind.
                return Ok(Claim::Idle);
            }
            let path = dir.join(SOCKET_NAME);
            // The lock proves no live instance owns it, so a socket left behind is stale.
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            let listener = bind_private(dir, &path)?;
            listener.set_nonblocking(true)?;
            Ok(Claim::Owner {
                lock,
                listener,
                socket: SocketFile(path),
            })
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
            send(&dir.join(SOCKET_NAME), command)?;
            Ok(Claim::Forwarded)
        }
        Err(error) => Err(error.into()),
    }
}

/// Binds the control socket at `path` and restricts it to mode 0600 before it takes its final name.
/// It is bound under a staging name in the same directory, so the bind itself runs with the umask's
/// mode for a moment. That window is covered only because `dir` (the XDG runtime directory) can be
/// entered by its owner alone.
fn bind_private(dir: &Path, path: &Path) -> io::Result<UnixListener> {
    let staging = dir.join(format!("{SOCKET_NAME}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&staging);
    let listener = UnixListener::bind(&staging)?;
    let placed = std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o600))
        .and_then(|()| std::fs::rename(&staging, path));
    if let Err(error) = placed {
        let _ = std::fs::remove_file(&staging);
        return Err(error);
    }
    Ok(listener)
}

/// Sends one command to the running instance over its socket. The owner takes the lock before it
/// binds the socket, so a socket that is not there yet is retried for a short while.
fn send(path: &Path, command: Command) -> io::Result<()> {
    let mut attempts = 0;
    let mut stream = loop {
        match UnixStream::connect(path) {
            Ok(stream) => break stream,
            Err(error)
                if attempts < CONNECT_ATTEMPTS
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
            {
                attempts += 1;
                std::thread::sleep(CONNECT_RETRY);
            }
            Err(error) => return Err(error),
        }
    };
    stream.set_write_timeout(Some(READ_TIMEOUT))?;
    writeln!(stream, "{}", command.word())
}

/// A client that has connected but has not yet sent a complete command line.
struct Pending {
    stream: UnixStream,
    line: Vec<u8>,
    deadline: Instant,
}

/// What one read pass learned about a pending client.
enum Progress {
    Waiting,
    Finished(Option<Command>),
}

impl Pending {
    /// Reads what the client has sent so far, without blocking.
    fn poll(&mut self, now: Instant) -> Progress {
        let mut chunk = [0u8; MAX_LINE];
        loop {
            match self.stream.read(&mut chunk) {
                // The client closed its side: whatever arrived is its command.
                Ok(0) => return Progress::Finished(self.command()),
                Ok(read) => {
                    self.line.extend_from_slice(&chunk[..read]);
                    if self.line.contains(&b'\n') || self.line.len() > MAX_LINE {
                        return Progress::Finished(self.command());
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return Progress::Finished(None),
            }
        }
        if now >= self.deadline {
            Progress::Finished(None)
        } else {
            Progress::Waiting
        }
    }

    /// The command on the first line received, if it is one.
    fn command(&self) -> Option<Command> {
        let text = std::str::from_utf8(&self.line).ok()?;
        Command::parse(text.split('\n').next()?)
    }
}

/// The clients of the control socket. They are read without blocking, so a silent or slow client
/// cannot hold up input or repaints. The loop polls them until each one finishes or times out.
#[derive(Default)]
pub struct Connections {
    pending: Vec<Pending>,
    /// Set while the listener is paused after running out of descriptors: it is not polled again
    /// before this instant. The caller unpolls the listener while this is set.
    paused_until: Option<Instant>,
}

/// True when `error` from `accept` means the process or the system has no descriptor left. The
/// backlog then stays readable, so the listener must be left alone for a while.
fn out_of_descriptors(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        matches!(
            Errno::from_raw_os_error(code),
            Errno::MFILE | Errno::NFILE | Errno::NOBUFS | Errno::NOMEM
        )
    })
}

impl Connections {
    /// Takes up to `MAX_ACCEPTS` pending connections from the listener. Their lines are read by
    /// [`Connections::drain`]. On descriptor exhaustion it pauses instead of retrying at once.
    pub fn accept(&mut self, listener: &UnixListener, now: Instant) {
        for _ in 0..MAX_ACCEPTS {
            match listener.accept() {
                Ok((stream, _)) => {
                    if stream.set_nonblocking(true).is_ok() {
                        self.pending.push(Pending {
                            stream,
                            line: Vec::new(),
                            deadline: now + READ_TIMEOUT,
                        });
                    }
                }
                Err(error) => {
                    if out_of_descriptors(&error) {
                        self.pause_for_descriptors(now);
                    }
                    return;
                }
            }
        }
    }

    fn pause_for_descriptors(&mut self, now: Instant) {
        self.paused_until = Some(now + ACCEPT_BACKOFF);
    }

    /// Whether the listener is paused and must be unpolled until [`Connections::resume_due`].
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.paused_until.is_some()
    }

    /// Ends the pause once its back-off has passed. Returns true exactly once per pause, when the
    /// caller must poll the listener again.
    #[must_use]
    pub fn resume_due(&mut self, now: Instant) -> bool {
        if self.paused_until.is_some_and(|until| now >= until) {
            self.paused_until = None;
            true
        } else {
            false
        }
    }

    /// Time left in the pause, so the loop wakes in time to resume the listener.
    #[must_use]
    pub fn pause_remaining(&self, now: Instant) -> Option<Duration> {
        self.paused_until
            .map(|until| until.saturating_duration_since(now))
    }

    /// Reads every pending client as far as it has sent, and returns the commands now complete.
    /// Clients that finished, failed, or passed their deadline are dropped. An unknown word yields
    /// nothing.
    pub fn drain(&mut self, now: Instant) -> Vec<Command> {
        let mut commands = Vec::new();
        self.pending.retain_mut(|pending| match pending.poll(now) {
            Progress::Waiting => true,
            Progress::Finished(command) => {
                commands.extend(command);
                false
            }
        });
        commands
    }

    /// Whether a client is still sending its line, so the loop should come back soon.
    #[must_use]
    pub fn is_waiting(&self) -> bool {
        !self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flamewm-osk-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_silent_client_is_dropped_at_its_deadline_without_blocking() {
        let dir = scratch("silent");
        let path = dir.join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let _silent = UnixStream::connect(&path).unwrap();
        let start = Instant::now();
        let mut connections = Connections::default();
        connections.accept(&listener, start);
        assert_eq!(connections.drain(start).len(), 0);
        assert!(connections.is_waiting(), "still inside its deadline");
        assert_eq!(connections.drain(start + READ_TIMEOUT).len(), 0);
        assert!(
            !connections.is_waiting(),
            "dropped once its deadline passes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_command_is_read_behind_a_silent_client() {
        let dir = scratch("behind");
        let path = dir.join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let _silent = UnixStream::connect(&path).unwrap();
        let mut sender = UnixStream::connect(&path).unwrap();
        writeln!(sender, "hide").unwrap();
        let start = Instant::now();
        let mut connections = Connections::default();
        connections.accept(&listener, start);
        assert_eq!(connections.drain(start), vec![Command::Hide]);
        assert!(
            connections.is_waiting(),
            "the silent client is still pending"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn send_waits_for_a_socket_that_is_bound_late() {
        let dir = scratch("late");
        let path = dir.join("control.sock");
        let binder = {
            let path = path.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(60));
                UnixListener::bind(&path).unwrap()
            })
        };
        let result = send(&path, Command::Show);
        let _listener = binder.join().unwrap();
        assert!(result.is_ok(), "{result:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_descriptor_exhaustion_counts_as_out_of_descriptors() {
        let os = |errno: Errno| io::Error::from_raw_os_error(errno.raw_os_error());
        assert!(out_of_descriptors(&os(Errno::MFILE)));
        assert!(out_of_descriptors(&os(Errno::NFILE)));
        assert!(out_of_descriptors(&os(Errno::NOBUFS)));
        assert!(out_of_descriptors(&os(Errno::NOMEM)));
        assert!(!out_of_descriptors(&os(Errno::INTR)));
        assert!(!out_of_descriptors(&io::Error::from(
            io::ErrorKind::WouldBlock
        )));
    }

    #[test]
    fn descriptor_exhaustion_pauses_the_listener_and_resumes_once() {
        let start = Instant::now();
        let mut connections = Connections::default();
        assert!(!connections.is_paused());
        connections.pause_for_descriptors(start);
        assert!(connections.is_paused());
        assert_eq!(connections.pause_remaining(start), Some(ACCEPT_BACKOFF));
        assert!(!connections.resume_due(start + ACCEPT_BACKOFF / 2));
        assert!(connections.is_paused(), "still inside the back-off");
        assert!(connections.resume_due(start + ACCEPT_BACKOFF));
        assert!(!connections.is_paused());
        assert_eq!(connections.pause_remaining(start), None);
        assert!(
            !connections.resume_due(start + ACCEPT_BACKOFF * 2),
            "a resume is reported once per pause"
        );
    }

    #[test]
    fn a_paused_listener_keeps_its_backlog_for_later() {
        let dir = scratch("paused");
        let path = dir.join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut sender = UnixStream::connect(&path).unwrap();
        writeln!(sender, "show").unwrap();
        let start = Instant::now();
        let mut connections = Connections::default();
        // Paused: the listener is not polled, so nothing is taken from the backlog yet.
        connections.pause_for_descriptors(start);
        assert_eq!(connections.drain(start).len(), 0);
        // Resumed: the same connection is accepted and its command read.
        assert!(connections.resume_due(start + ACCEPT_BACKOFF));
        connections.accept(&listener, start + ACCEPT_BACKOFF);
        assert_eq!(
            connections.drain(start + ACCEPT_BACKOFF),
            vec![Command::Show]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
