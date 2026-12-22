//! Own only the shell and desktop started with XWayland. The compositor and
//! other autostart applications never participate in a component reload.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use flamewm_session_core::component_reload::{ControlServer, Operation, Readiness, Request};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::OwnedFd;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process, pidfd_open};

const START_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

struct Component {
    program: String,
    child: Option<Child>,
    pidfd: Option<OwnedFd>,
    ready: bool,
}

fn role(program: &str) -> Option<&'static str> {
    match Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
    {
        Some("flamewm-desktop") => Some("desktop"),
        Some("flamewm-shell") => Some("shell"),
        _ => None,
    }
}

fn runnable(program: &str) -> bool {
    let executable = |path: &Path| {
        path.metadata()
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return executable(Path::new(program));
    }
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir: PathBuf| executable(&dir.join(program)))
    })
}

fn wait_fd(fd: &OwnedFd, timeout: Duration) -> Result<bool, String> {
    let timeout = Timespec::try_from(timeout).map_err(|error| error.to_string())?;
    let mut fds = [PollFd::new(fd, PollFlags::IN)];
    match poll(&mut fds, Some(&timeout)) {
        Ok(count) => Ok(count != 0),
        Err(error) => Err(error.to_string()),
    }
}

impl Component {
    fn launch(&mut self, display: u32, ready: &Readiness) -> Result<(), String> {
        let mut command = Command::new(&self.program);
        command
            .stdin(Stdio::null())
            .env("DISPLAY", format!(":{display}"))
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("FLAMEWM_SESSION_LOGOUT_MARKER")
            .env_remove("FLAMEWM_SESSION_LOGOUT_OWNER")
            .env("GDK_BACKEND", "x11")
            .env("QT_QPA_PLATFORM", "xcb")
            .env("SDL_VIDEODRIVER", "x11")
            .env("MOZ_ENABLE_WAYLAND", "0");
        ready.configure(&mut command);
        let mut child = flamewm_integrations_linux::realtime::spawn_user_program(&mut command)
            .map_err(|error| format!("start {}: {error}", self.program))?;
        let fd = match pidfd_open(Pid::from_child(&child), PidfdFlags::empty()) {
            Ok(fd) => fd,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("watch {}: {error}", self.program));
            }
        };
        self.child = Some(child);
        self.pidfd = Some(fd);
        self.ready = false;
        Ok(())
    }

    fn confirm(&mut self, ready: &Readiness) -> Result<(), String> {
        let child = self.child.as_ref().ok_or("component is not running")?;
        ready.wait(child, START_TIMEOUT)?;
        self.ready = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), String> {
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        let Some(fd) = self.pidfd.as_ref() else {
            return Err("missing child pidfd".into());
        };
        if child
            .try_wait()
            .map_err(|error| error.to_string())?
            .is_none()
        {
            let pid = Pid::from_child(&*child);
            kill_process(pid, Signal::TERM).map_err(|error| error.to_string())?;
            if !wait_fd(fd, STOP_TIMEOUT)? {
                kill_process(pid, Signal::KILL).map_err(|error| error.to_string())?;
                if !wait_fd(fd, STOP_TIMEOUT)? {
                    return Err(format!("{} did not exit", self.program));
                }
            }
        }
        child.wait().map_err(|error| error.to_string())?;
        self.child = None;
        self.pidfd = None;
        self.ready = false;
        Ok(())
    }

    fn running(&mut self) -> bool {
        self.ready
            && self
                .child
                .as_mut()
                .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }
}

fn check(components: &mut [Component]) -> Result<(), String> {
    for component in components {
        if !runnable(&component.program) || !component.running() {
            return Err(format!("{} is missing or not ready", component.program));
        }
    }
    Ok(())
}

fn launch_all(components: &mut [Component], display: u32) -> Result<(), String> {
    let endpoints = components
        .iter()
        .map(|_| Readiness::new())
        .collect::<Result<Vec<_>, _>>()?;
    let mut errors = Vec::new();
    for (component, endpoint) in components.iter_mut().zip(&endpoints) {
        if let Err(error) = component.launch(display, endpoint) {
            errors.push(error);
        }
    }
    for (component, endpoint) in components.iter_mut().zip(&endpoints) {
        if component.child.is_some()
            && let Err(error) = component.confirm(endpoint)
        {
            errors.push(format!("{}: {error}", component.program));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn reload(components: &mut [Component], display: u32) -> Result<(), String> {
    check(components)?;
    // Check that readiness endpoints can be allocated before stopping the UI.
    // launch_all creates the endpoints used for the actual launches.
    let _probe = Readiness::new()?;
    for component in components.iter_mut() {
        component.stop()?;
    }
    launch_all(components, display)
}

fn run(
    display: u32,
    mut components: Vec<Component>,
    requests: mpsc::Receiver<Request>,
    mut wake: UnixStream,
) {
    if let Err(error) = launch_all(&mut components, display) {
        eprintln!("flamewm-wayland: component startup: {error}");
    }
    loop {
        let events = {
            let mut fds = vec![PollFd::new(&wake, PollFlags::IN)];
            for component in &components {
                if let Some(fd) = &component.pidfd {
                    fds.push(PollFd::new(fd, PollFlags::IN));
                }
            }
            match poll(&mut fds, None) {
                Ok(_) => fds.iter().map(|fd| fd.revents()).collect::<Vec<_>>(),
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => {
                    eprintln!("flamewm-wayland: component watch failed: {error}");
                    break;
                }
            }
        };
        let mut index = 1;
        for component in &mut components {
            if component.pidfd.is_some() {
                if !events[index].is_empty() {
                    if let Some(child) = component.child.as_mut() {
                        let _ = child.try_wait();
                    }
                    component.child = None;
                    component.pidfd = None;
                    component.ready = false;
                }
                index += 1;
            }
        }
        if !events[0].is_empty() {
            let mut byte = [0];
            if wake.read_exact(&mut byte).is_err() {
                break;
            }
            if let Ok(request) = requests.try_recv() {
                let result = match request.operation {
                    Operation::Check => check(&mut components),
                    Operation::Reload => reload(&mut components, display),
                };
                let _ = request.reply.send(result);
            }
        }
    }
    for component in &mut components {
        let _ = component.stop();
    }
}

pub(crate) struct ComponentOwner {
    server: Option<ControlServer>,
    worker: Option<JoinHandle<()>>,
}

impl ComponentOwner {
    pub(crate) fn start(display: u32, autostart: &[String]) -> Result<(Self, Vec<String>), String> {
        let mut desktop = None;
        let mut shell = None;
        let mut other = Vec::new();
        for program in autostart {
            let slot = match role(program) {
                Some("desktop") => &mut desktop,
                Some("shell") => &mut shell,
                _ => {
                    other.push(program.clone());
                    continue;
                }
            };
            if slot.replace(program.clone()).is_some() {
                return Err("duplicate component autostart".into());
            }
        }
        let (Some(desktop), Some(shell)) = (desktop, shell) else {
            return Err("both desktop and shell autostart entries are required".into());
        };
        let components = [desktop, shell]
            .into_iter()
            .map(|program| Component {
                program,
                child: None,
                pidfd: None,
                ready: false,
            })
            .collect();
        let (wake, writer) = UnixStream::pair().map_err(|error| error.to_string())?;
        let (server, requests) = ControlServer::start_waking(&format!(":{display}"), Some(writer))?;
        let worker = std::thread::Builder::new()
            .name("flamewm-components".into())
            .spawn(move || run(display, components, requests, wake))
            .map_err(|error| error.to_string())?;
        Ok((
            Self {
                server: Some(server),
                worker: Some(worker),
            },
            other,
        ))
    }
}

impl Drop for ComponentOwner {
    fn drop(&mut self) {
        self.server.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_named_components_are_selected() {
        assert_eq!(role("/usr/bin/flamewm-desktop"), Some("desktop"));
        assert_eq!(role("flamewm-shell"), Some("shell"));
        assert_eq!(role("/usr/bin/firefox"), None);
        assert!(ComponentOwner::start(0, &["flamewm-shell".into()]).is_err());
        assert!(
            ComponentOwner::start(0, &["flamewm-shell".into(), "flamewm-shell".into()]).is_err()
        );
    }
}
