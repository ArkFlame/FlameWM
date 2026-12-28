#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAction {
    Lock,
    /// Runs the lock screen in non-grabbing preview mode; exits on any input.
    LockPreview,
    Logout,
    Suspend,
    Hibernate,
    Reboot,
    Shutdown,
    /// Runs the screensaver in non-grabbing preview mode; exits on any input.
    ScreensaverPreview,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionCapabilities {
    pub lock: bool,
    pub logout: bool,
    pub suspend: bool,
    pub hibernate: bool,
    pub reboot: bool,
    pub shutdown: bool,
}

/// Whether a `/sys/power/state` listing advertises hibernation (`disk`).
#[must_use]
pub fn hibernate_state_supported(power_state: &str) -> bool {
    power_state.split_whitespace().any(|state| state == "disk")
}

/// One power transition the session can request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerVerb {
    Suspend,
    Hibernate,
    Reboot,
    Poweroff,
}

/// The program and arguments that perform a [`PowerVerb`] on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerCommand {
    pub program: String,
    pub args: Vec<String>,
}

const SYSTEMCTL: [&str; 2] = ["/usr/bin/systemctl", "/bin/systemctl"];
const SUDO: [&str; 2] = ["/usr/bin/sudo", "/bin/sudo"];

/// Picks the command for `verb`. `systemctl` when systemd runs the system (logind authorizes it);
/// otherwise the classic sysvinit/runit tools (`reboot`, `poweroff`, `pm-suspend`, `pm-hibernate`),
/// through `sudo -n` when the user is not root (antiX allows exactly these without a password; a
/// refused `sudo -n` fails at once instead of waiting for a prompt that nobody can answer). With
/// neither available the action is not offered. Pure over `exists`, so the choice is tested.
#[must_use]
pub fn plan_power(
    verb: PowerVerb,
    systemd_running: bool,
    is_root: bool,
    exists: &dyn Fn(&str) -> bool,
) -> Option<PowerCommand> {
    let first = |paths: &[&str]| {
        paths
            .iter()
            .find(|path| exists(path))
            .map(|p| (*p).to_owned())
    };
    let systemctl = || {
        let word = systemctl_word(verb);
        first(&SYSTEMCTL).map(|program| PowerCommand {
            program,
            args: vec![word.to_owned()],
        })
    };
    if systemd_running && let Some(command) = systemctl() {
        return Some(command);
    }
    let (tool, dirs): (&str, [&str; 4]) = match verb {
        PowerVerb::Reboot => ("reboot", ["/sbin", "/usr/sbin", "/usr/bin", "/bin"]),
        PowerVerb::Poweroff => ("poweroff", ["/sbin", "/usr/sbin", "/usr/bin", "/bin"]),
        PowerVerb::Suspend => ("pm-suspend", ["/usr/sbin", "/sbin", "/usr/bin", "/bin"]),
        PowerVerb::Hibernate => ("pm-hibernate", ["/usr/sbin", "/sbin", "/usr/bin", "/bin"]),
    };
    let tool_path = dirs
        .iter()
        .map(|dir| format!("{dir}/{tool}"))
        .find(|path| exists(path));
    let Some(tool_path) = tool_path else {
        // No sysvinit-style tool: a systemctl on a host that is not running systemd is the last
        // resort, so a half-installed systemd keeps the behavior it had.
        return systemctl();
    };
    if is_root {
        return Some(PowerCommand {
            program: tool_path,
            args: Vec::new(),
        });
    }
    let sudo = first(&SUDO)?;
    Some(PowerCommand {
        program: sudo,
        args: vec!["-n".to_owned(), tool_path],
    })
}

fn systemctl_word(verb: PowerVerb) -> &'static str {
    match verb {
        PowerVerb::Suspend => "suspend",
        PowerVerb::Hibernate => "hibernate",
        PowerVerb::Reboot => "reboot",
        PowerVerb::Poweroff => "poweroff",
    }
}
/// [`plan_power`] against the running system: `/run/systemd/system` marks a systemd boot, and the
/// effective uid decides whether the tool runs directly. The uid is asked from the kernel: the owner
/// of `/proc/self` reads as root for a process that is not dumpable, which would run the tool without
/// `sudo` and fail.
#[must_use]
pub fn power_command(verb: PowerVerb) -> Option<PowerCommand> {
    let systemd_running = std::path::Path::new("/run/systemd/system").is_dir();
    let is_root = rustix::process::geteuid().as_raw() == 0;
    plan_power(verb, systemd_running, is_root, &|path| {
        std::path::Path::new(path).is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::hibernate_state_supported;

    #[test]
    fn hibernate_needs_disk_sleep_in_the_power_state_listing() {
        assert!(hibernate_state_supported("freeze mem disk"));
        assert!(hibernate_state_supported("disk"));
        assert!(!hibernate_state_supported("freeze mem"));
        assert!(!hibernate_state_supported(""));
    }
}

#[cfg(test)]
mod power_tests {
    use super::{PowerVerb, plan_power};

    fn has<'a>(list: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
        move |path| list.contains(&path)
    }

    #[test]
    fn systemd_hosts_keep_systemctl() {
        let plan = plan_power(
            PowerVerb::Poweroff,
            true,
            false,
            &has(&["/usr/bin/systemctl", "/sbin/poweroff"]),
        )
        .expect("plan");
        assert_eq!(plan.program, "/usr/bin/systemctl");
        assert_eq!(plan.args, ["poweroff"]);
    }

    #[test]
    fn antix_style_hosts_use_sudo_n_with_the_classic_tools() {
        let host = has(&["/sbin/poweroff", "/sbin/reboot", "/usr/bin/sudo"]);
        let plan = plan_power(PowerVerb::Reboot, false, false, &host).expect("plan");
        assert_eq!(plan.program, "/usr/bin/sudo");
        assert_eq!(plan.args, ["-n", "/sbin/reboot"]);
    }

    #[test]
    fn root_runs_the_tool_directly() {
        let plan =
            plan_power(PowerVerb::Poweroff, false, true, &has(&["/sbin/poweroff"])).expect("plan");
        assert_eq!(
            (plan.program.as_str(), plan.args.len()),
            ("/sbin/poweroff", 0)
        );
    }

    #[test]
    fn nothing_available_means_not_offered() {
        assert!(plan_power(PowerVerb::Suspend, false, false, &has(&[])).is_none());
        // A non-root user without sudo cannot use the classic tool either.
        assert!(plan_power(PowerVerb::Reboot, false, false, &has(&["/sbin/reboot"])).is_none());
    }

    #[test]
    fn a_stray_systemctl_is_the_last_resort() {
        let plan = plan_power(
            PowerVerb::Reboot,
            false,
            false,
            &has(&["/usr/bin/systemctl"]),
        )
        .expect("plan");
        assert_eq!(plan.program, "/usr/bin/systemctl");
    }
}
