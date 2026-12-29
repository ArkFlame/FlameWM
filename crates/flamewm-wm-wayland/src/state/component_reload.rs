//! Own only the shell and desktop started with `XWayland`. The compositor and
//! other autostart applications never participate in a component reload.

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use super::process::export_wayland_socket;
use flamewm_session_core::component_reload::{ControlServer, Operation, Readiness, Request};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::OwnedFd;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process, pidfd_open};

const START_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

struct Component {
    program: String,
    /// `XCURSOR_SIZE` for this X client: the device size, not the nominal one the compositor inherits.
    cursor_size: u32,
    child: Option<Child>,
    pidfd: Option<OwnedFd>,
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
    let executable = flamewm_api::paths::is_executable_file;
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
    fn launch(&mut self, display: u32, socket: &str, ready: &Readiness) -> Result<(), String> {
        // Resolved first: `session_scope` wraps only an absolute executable path. The wrapper puts the
        // shell and desktop in `session.slice` (CPUWeight=200) as the supervisor does; nice alone cannot
        // win against another login session's scope, which has its own CPU weight.
        let program = if self.program.contains('/') {
            PathBuf::from(&self.program)
        } else {
            flamewm_api::paths::find_in_path(&self.program)
                .unwrap_or_else(|| PathBuf::from(&self.program))
        };
        let mut command =
            flamewm_session_core::session_scope::component_command(program.as_os_str());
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
        // The X clients are drawn in device pixels (XWayland runs at the client scale), so their theme is loaded at
        // the device size like every other child (`state::process::child_cursor_size`).
        command.env("XCURSOR_SIZE", self.cursor_size.to_string());
        // The shell inherits this, so its shortcut and button launches still find the Wayland socket.
        export_wayland_socket(&mut command, socket);
        ready.configure(&mut command);
        // Not `spawn_user_program`: the shell and desktop keep the boost they inherit from the compositor,
        // which is boosted when it forks them. A reset here would put them at nice 0 and leave their
        // start-up boost to a RealtimeKit or direct call that is refused under load.
        let mut child = command
            .spawn()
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
        Ok(())
    }

    fn confirm(&mut self, ready: &Readiness) -> Result<(), String> {
        let child = self.child.as_ref().ok_or("component is not running")?;
        match ready.wait(child, START_TIMEOUT) {
            Ok(()) => Ok(()),
            Err(error) => {
                // An exited child is reaped now; a live one waits for the next reload.
                self.forget_if_exited();
                Err(error)
            }
        }
    }

    fn forget_if_exited(&mut self) {
        if self
            .child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(Some(_))))
        {
            self.child = None;
            self.pidfd = None;
        }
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
            if let Err(error) = kill_process(pid, Signal::TERM)
                && error != rustix::io::Errno::SRCH
            {
                return Err(error.to_string());
            }
            if !wait_fd(fd, STOP_TIMEOUT)? {
                if let Err(error) = kill_process(pid, Signal::KILL)
                    && error != rustix::io::Errno::SRCH
                {
                    return Err(error.to_string());
                }
                if !wait_fd(fd, STOP_TIMEOUT)? {
                    return Err(format!("{} did not exit", self.program));
                }
            }
        }
        child.wait().map_err(|error| error.to_string())?;
        self.child = None;
        self.pidfd = None;
        Ok(())
    }
}

fn check(components: &mut [Component]) -> Result<(), String> {
    for component in components {
        // A previous reload may have left a component stopped. The owner still
        // knows which child belongs to it, so allow a retry in that state.
        if !runnable(&component.program) {
            return Err(format!("{} is not executable", component.program));
        }
    }
    Ok(())
}

fn launch_all(components: &mut [Component], display: u32, socket: &str) -> Result<(), String> {
    let endpoints = components
        .iter()
        .map(|_| Readiness::new())
        .collect::<Result<Vec<_>, _>>()?;
    launch_with_endpoints(components, display, socket, &endpoints)
}

fn launch_with_endpoints(
    components: &mut [Component],
    display: u32,
    socket: &str,
    endpoints: &[Readiness],
) -> Result<(), String> {
    // Dependency order, as the X11 supervisor: each component is confirmed ready before the next
    // one starts. An unready component stays under watch (a later reload retries it), and a slot
    // whose old child is still alive is never replaced.
    let mut errors = Vec::new();
    for (component, endpoint) in components.iter_mut().zip(endpoints) {
        if component.child.is_some() {
            errors.push(format!(
                "{} is still running; not replaced",
                component.program
            ));
        } else if let Err(error) = component.launch(display, socket, endpoint) {
            errors.push(error);
        } else if let Err(error) = component.confirm(endpoint) {
            errors.push(format!("{}: {error}", component.program));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn reload(components: &mut [Component], display: u32, socket: &str) -> Result<(), String> {
    check(components)?;
    // Allocate the actual endpoints before stopping either UI component.
    let endpoints = components
        .iter()
        .map(|_| Readiness::new())
        .collect::<Result<Vec<_>, _>>()?;
    // Stop dependents first (shell, then desktop), matching the X11 supervisor.
    let mut errors = Vec::new();
    for component in components.iter_mut().rev() {
        if let Err(error) = component.stop() {
            errors.push(error);
        }
    }
    // Stopped slots are replaced even when another stop failed; the failed slot is skipped.
    if let Err(error) = launch_with_endpoints(components, display, socket, &endpoints) {
        errors.push(error);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn run(
    display: u32,
    socket: &str,
    mut components: Vec<Component>,
    requests: mpsc::Receiver<Request>,
    mut wake: UnixStream,
) {
    if let Err(error) = launch_all(&mut components, display, socket) {
        flamewm_api::diag_eprintln!("flamewm-wayland: component startup: {error}");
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
                Ok(_) => fds
                    .iter()
                    .map(rustix::event::PollFd::revents)
                    .collect::<Vec<_>>(),
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => {
                    flamewm_api::diag_eprintln!("flamewm-wayland: component watch failed: {error}");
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
                    Operation::Reload => reload(&mut components, display, socket),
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
    pub(crate) fn start(
        display: u32,
        socket: &str,
        autostart: &[String],
        cursor_size: u32,
    ) -> Result<(Self, Vec<String>), String> {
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
                cursor_size,
                child: None,
                pidfd: None,
            })
            .collect();
        let (wake, writer) = UnixStream::pair().map_err(|error| error.to_string())?;
        let (server, requests) = ControlServer::start_waking(&format!(":{display}"), Some(writer))?;
        let socket = socket.to_owned();
        let worker = std::thread::Builder::new()
            .name("flamewm-components".into())
            .spawn(move || run(display, &socket, components, requests, wake))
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

    fn stopped_component(program: &str) -> Component {
        Component {
            program: program.into(),
            cursor_size: 24,
            child: None,
            pidfd: None,
        }
    }

    #[test]
    fn reload_preflight_allows_recovery_of_stopped_components() {
        let mut components = [stopped_component("/bin/true")];
        assert!(check(&mut components).is_ok());
        assert!(components[0].child.is_none());
        components[0].program = "/nonexistent/flamewm-shell".into();
        assert!(check(&mut components).is_err());
    }

    #[test]
    fn failed_readiness_reaps_the_unready_child() {
        let mut components = [stopped_component("/bin/false")];
        assert!(launch_all(&mut components, 0, "wayland-test").is_err());
        assert!(components[0].child.is_none());
        assert!(components[0].pidfd.is_none());
        assert!(check(&mut components).is_ok());
    }

    #[test]
    fn only_the_two_named_components_are_selected() {
        assert_eq!(role("/usr/bin/flamewm-desktop"), Some("desktop"));
        assert_eq!(role("flamewm-shell"), Some("shell"));
        assert_eq!(role("/usr/bin/firefox"), None);
        assert!(
            ComponentOwner::start(0, "wayland-test", &["flamewm-shell".into()], 24).is_err()
        );
        assert!(
            ComponentOwner::start(
                0,
                "wayland-test",
                &["flamewm-shell".into(), "flamewm-shell".into()],
                24,
            )
            .is_err()
        );
    }
}
