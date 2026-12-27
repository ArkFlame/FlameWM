//! One instance per session, and the control socket that toggles it.
//!
//! The first launch takes an exclusive `flock` on `$XDG_RUNTIME_DIR/flamewm-osk.lock` and listens on
//! `flamewm-osk.sock` beside it. A later launch finds the lock taken and sends its command to that
//! socket, so starting the keyboard from the Start menu again hides it, and the same command works
//! from a script or a taskbar item.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

const LOCK_NAME: &str = "flamewm-osk.lock";
const SOCKET_NAME: &str = "flamewm-osk.sock";
/// How long a silent client may hold the control socket before it is dropped.
const READ_TIMEOUT: Duration = Duration::from_millis(200);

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
    Owner { lock: File, listener: UnixListener },
    /// Another instance was running and has received the command.
    Forwarded,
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
            let path = dir.join(SOCKET_NAME);
            // The lock proves no live instance owns it, so a socket left behind is stale.
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            let listener = UnixListener::bind(&path)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            Ok(Claim::Owner { lock, listener })
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
            send(&dir.join(SOCKET_NAME), command)?;
            Ok(Claim::Forwarded)
        }
        Err(error) => Err(error.into()),
    }
}

/// Sends one command to the running instance over its socket.
fn send(path: &Path, command: Command) -> io::Result<()> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_write_timeout(Some(READ_TIMEOUT))?;
    writeln!(stream, "{}", command.word())
}

/// Accepts every pending connection on the listener and returns the commands they sent. A
/// connection with an unknown word is ignored. The listener is non-blocking.
pub fn accept_pending(listener: &UnixListener) -> Vec<Command> {
    let mut commands = Vec::new();
    loop {
        // Any error, WouldBlock included, ends this pass; the next readiness event retries.
        match listener.accept() {
            Ok((stream, _)) => commands.extend(read_command(stream)),
            Err(_) => return commands,
        }
    }
}

/// Reads one command line from a client. A silent or broken client yields nothing.
fn read_command(stream: UnixStream) -> Option<Command> {
    stream.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    Command::parse(&line)
}
