//! Same-user, per-display control for restarting the desktop and shell only.
//!
//! Linux abstract sockets avoid stale filesystem entries. Both ends verify the
//! kernel's peer credentials. The session owner decides which children to stop.

use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use rustix::net::sockopt::socket_peercred;
use rustix::process::getuid;

const READY_ENV: &str = "FLAMEWM_COMPONENT_READY_SOCKET";
const CONTROL_TIMEOUT: Duration = Duration::from_secs(60);
/// Pause before accepting again after a transient accept failure.
const ACCEPT_RETRY: Duration = Duration::from_millis(50);
static NEXT_READY: AtomicU64 = AtomicU64::new(0);

fn display_name(display: &str) -> Result<&str, String> {
    let display = display
        .strip_prefix(':')
        .or_else(|| display.strip_prefix("unix:"))
        .ok_or("a local X11 display is required")?;
    let number = display.split('.').next().unwrap_or("");
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("invalid X11 display number".into());
    }
    Ok(number)
}

fn address(name: &str) -> Result<SocketAddr, String> {
    SocketAddr::from_abstract_name(name.as_bytes()).map_err(|error| error.to_string())
}

fn control_address(display: &str) -> Result<SocketAddr, String> {
    address(&format!(
        "flamewm-components-{}-{}",
        getuid().as_raw(),
        display_name(display)?
    ))
}

fn same_user(stream: &UnixStream) -> Result<rustix::process::Pid, String> {
    let credentials = socket_peercred(stream).map_err(|error| error.to_string())?;
    if credentials.uid != getuid() {
        return Err("component control peer belongs to another user".into());
    }
    Ok(credentials.pid)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Check,
    Reload,
}

pub struct Request {
    pub operation: Operation,
    pub reply: mpsc::SyncSender<Result<(), String>>,
}

/// The socket thread only transports requests. The owner must service the
/// channel from its own supervision loop and reply after the operation.
pub struct ControlServer {
    stop: Arc<AtomicBool>,
    address: SocketAddr,
}

impl ControlServer {
    pub fn start(display: &str) -> Result<(Self, mpsc::Receiver<Request>), String> {
        Self::start_waking(display, None)
    }

    /// Optionally wake a poll-based owner after delivering a request.
    pub fn start_waking(
        display: &str,
        mut wake: Option<UnixStream>,
    ) -> Result<(Self, mpsc::Receiver<Request>), String> {
        let address = control_address(display)?;
        let listener = UnixListener::bind_addr(&address).map_err(|error| error.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("flamewm-component-control".into())
            .spawn(move || {
                loop {
                    let mut stream = match listener.accept() {
                        Ok((stream, _)) => stream,
                        Err(_) if thread_stop.load(Ordering::Acquire) => break,
                        // A transient failure (descriptor exhaustion, an aborted handshake) must not
                        // end the control thread while this server is still registered: retry after
                        // a short pause, so a persistent failure costs no busy loop.
                        Err(_) => {
                            std::thread::sleep(ACCEPT_RETRY);
                            continue;
                        }
                    };
                    if thread_stop.load(Ordering::Acquire) {
                        break;
                    }
                    if same_user(&stream).is_err() {
                        continue;
                    }
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                    let mut byte = [0];
                    if stream.read_exact(&mut byte).is_err() {
                        continue;
                    }
                    let operation = match byte[0] {
                        b'C' => Operation::Check,
                        b'R' => Operation::Reload,
                        _ => continue,
                    };
                    let (reply, result) = mpsc::sync_channel(1);
                    let response = if sender.send(Request { operation, reply }).is_err() {
                        Err("session owner is unavailable".to_owned())
                    } else {
                        if let Some(wake) = wake.as_mut() {
                            let _ = wake.write_all(&[1]);
                        }
                        result
                            .recv_timeout(CONTROL_TIMEOUT)
                            .unwrap_or_else(|_| Err("session owner did not respond".into()))
                    };
                    let message = match response {
                        Ok(()) => "OK\n".to_owned(),
                        Err(error) => {
                            format!("ERR {}\n", error.chars().take(400).collect::<String>())
                        }
                    };
                    let _ = stream.write_all(message.as_bytes());
                }
            })
            .map_err(|error| error.to_string())?;
        Ok((Self { stop, address }, receiver))
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = UnixStream::connect_addr(&self.address);
    }
}

/// Request the operation from the owner of this exact local display.
pub fn request(display: &str, operation: Operation) -> Result<(), String> {
    let mut stream = UnixStream::connect_addr(&control_address(display)?)
        .map_err(|error| format!("no live component controller for {display}: {error}"))?;
    same_user(&stream)?;
    stream
        .set_read_timeout(Some(CONTROL_TIMEOUT + Duration::from_secs(1)))
        .map_err(|error| error.to_string())?;
    stream
        .write_all(&[match operation {
            Operation::Check => b'C',
            Operation::Reload => b'R',
        }])
        .map_err(|error| error.to_string())?;
    let mut response = String::new();
    stream
        .take(2048)
        .read_to_string(&mut response)
        .map_err(|error| error.to_string())?;
    match response.strip_suffix('\n') {
        Some("OK") => Ok(()),
        Some(error) if error.starts_with("ERR ") => Err(error[4..].to_owned()),
        _ => Err("invalid component controller response".into()),
    }
}

/// A fresh endpoint for a single child launch. Only that child's PID can
/// acknowledge readiness, even if another same-user process knows the name.
pub struct Readiness {
    name: String,
    listener: UnixListener,
}

impl Readiness {
    pub fn new() -> Result<Self, String> {
        let name = format!(
            "flamewm-ready-{}-{}-{}",
            getuid().as_raw(),
            std::process::id(),
            NEXT_READY.fetch_add(1, Ordering::Relaxed)
        );
        let listener =
            UnixListener::bind_addr(&address(&name)?).map_err(|error| error.to_string())?;
        // Readiness is checked by poll before each accept; a connection that vanishes in between
        // must not block the accept (which would ignore the pidfd and the deadline).
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        Ok(Self { name, listener })
    }

    pub fn configure(&self, command: &mut std::process::Command) {
        command.env(READY_ENV, &self.name);
    }

    pub fn wait(&self, child: &Child, timeout: Duration) -> Result<(), String> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        use rustix::process::{Pid, PidfdFlags, pidfd_open};
        // A failed component should be reported promptly when pidfds are available.
        let pidfd = pidfd_open(Pid::from_child(child), PidfdFlags::empty()).ok();
        let deadline = Instant::now() + timeout;
        // The poll set does not change between turns, so it is built once, not per wakeup.
        let mut fds = vec![PollFd::new(&self.listener, PollFlags::IN)];
        if let Some(fd) = pidfd.as_ref() {
            fds.push(PollFd::new(fd, PollFlags::IN));
        }
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("component did not report readiness before the deadline".into());
            }
            let time = Timespec::try_from(remaining).map_err(|error| error.to_string())?;
            match poll(&mut fds, Some(&time)) {
                Ok(0) => continue,
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(error.to_string()),
            }
            // Prefer a readiness connection already queued by the child: it may exit right
            // after reporting, and the pidfd becomes readable at the same time.
            if fds[0].revents().contains(PollFlags::IN) {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        let ours = same_user(&stream)
                            .is_ok_and(|pid| pid.as_raw_pid() as u32 == child.id());
                        if ours {
                            return Ok(());
                        }
                    }
                    // The queued connection went away between poll and accept; keep waiting.
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::Interrupted
                                | io::ErrorKind::ConnectionAborted
                        ) => {}
                    Err(error) => return Err(error.to_string()),
                }
            }
            if fds.get(1).is_some_and(|fd| !fd.revents().is_empty()) {
                return Err("component exited before reporting readiness".into());
            }
        }
    }
}

/// Called by the component after its initial UI has been initialized.
pub fn report_ready() -> Result<(), String> {
    let Some(name) = std::env::var_os(READY_ENV) else {
        return Ok(());
    };
    let name = name
        .into_string()
        .map_err(|_| "invalid readiness socket name")?;
    let stream = UnixStream::connect_addr(&address(&name)?).map_err(|error| error.to_string())?;
    same_user(&stream)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_display_names_share_the_screen_number() {
        assert_eq!(display_name(":12.1").unwrap(), "12");
        assert_eq!(display_name("unix:12").unwrap(), "12");
        assert!(display_name("host:12").is_err());
        assert!(display_name(":../12").is_err());
    }

    #[test]
    fn control_checks_are_delivered_to_the_owner() {
        let display = format!(":{}", std::process::id());
        let (_server, requests) = ControlServer::start(&display).unwrap();
        let client = std::thread::spawn(move || request(&display, Operation::Check));
        let request = requests.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(request.operation, Operation::Check);
        request.reply.send(Ok(())).unwrap();
        client.join().unwrap().unwrap();
    }

    #[test]
    fn readiness_reports_an_exited_child_without_waiting_for_the_deadline() {
        use rustix::process::{Pid, PidfdFlags, pidfd_open};
        let mut child = std::process::Command::new("/bin/false").spawn().unwrap();
        if pidfd_open(Pid::from_child(&child), PidfdFlags::empty()).is_ok() {
            let ready = Readiness::new().unwrap();
            let error = ready.wait(&child, Duration::from_secs(5)).unwrap_err();
            assert!(error.contains("exited"), "{error}");
        }
        let _ = child.wait();
    }

    #[test]
    fn readiness_child_entry() {
        if std::env::var_os("FLAMEWM_TEST_COMPONENT_CHILD").is_some() {
            report_ready().unwrap();
        }
    }

    #[test]
    fn readiness_accepts_the_launched_child() {
        let ready = Readiness::new().unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "component_reload::tests::readiness_child_entry"])
            .env("FLAMEWM_TEST_COMPONENT_CHILD", "1");
        ready.configure(&mut command);
        let mut child = command.spawn().unwrap();
        ready.wait(&child, Duration::from_secs(5)).unwrap();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn readiness_skips_a_foreign_connection_and_still_honours_the_deadline() {
        let ready = Readiness::new().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        // This test process is not the child, so its queued connection must not satisfy the wait,
        // and the wait must return at its deadline instead of blocking in accept.
        let _foreign = UnixStream::connect_addr(&address(&ready.name).unwrap()).unwrap();
        let started = Instant::now();
        let error = ready.wait(&child, Duration::from_millis(200)).unwrap_err();
        assert!(error.contains("deadline"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(3));
        let _ = child.kill();
        let _ = child.wait();
    }
}
