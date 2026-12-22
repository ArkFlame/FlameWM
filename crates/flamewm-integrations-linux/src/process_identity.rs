//! Bounded Linux process identity and conservative user-unit discovery.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;

use flamewm_api::resource_policy::{MemberSafety, UnitId};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Pid, PidfdFlags, getuid, pidfd_open};
use rustix::time::Timespec;

const MAX_PROC_BYTES: u64 = 64 * 1024;
const MAX_LINEAGE_DEPTH: usize = 16;
const PF_KTHREAD: u64 = 0x0020_0000;

/// Manager identity recorded on every unit proven from a window's process.
pub const USER_MANAGER: &str = "systemd-user";

/// Application ids that are never control targets, matched ASCII case-insensitively. `FlameWM`'s own
/// binaries are the compositor (`flamewm`, `flamewm-wayland`, `flamewm-wm`), the shell processes
/// (`flamewm-shell`, `flamewm-desktop`, `flamewm-quick-control`), the lock screen and the audio
/// helper. Terminal, explorer, settings and the other apps are ordinary user apps and stay eligible.
const PROTECTED_APP_IDS: &[&str] = &[
    "flamewm",
    "flamewm-wayland",
    "flamewm-wm",
    "flamewm-shell",
    "flamewm-desktop",
    "flamewm-quick-control",
    "flamewm-lock",
    "flamewm-audio-helper",
    "xwayland",
    "xdg-desktop-portal",
    "pipewire",
    "wireplumber",
    "pulseaudio",
    "swaylock",
    "gtklock",
    "gnome-keyring-daemon",
    "ibus-daemon",
    "fcitx5",
];

/// Protected id families: an id that starts with one of these hyphen- or dot-terminated prefixes.
const PROTECTED_APP_FAMILIES: &[&str] = &[
    "xdg-desktop-portal-",
    "org.freedesktop.portal.",
    "polkit-",
    "gnome-keyring-",
    "ibus-",
    "fcitx5-",
];

/// A process instance, optionally pinned by a kernel process descriptor.
#[derive(Debug)]
pub struct ProcessIdentity {
    /// Linux process identifier.
    pub pid: i32,
    /// Kernel start time in clock ticks since boot.
    pub start_time_ticks: u64,
    /// Real user identifier observed in procfs.
    pub uid: u32,
    /// Descriptor referring to this process instance when available.
    pub pidfd: Option<OwnedFd>,
}

/// The conservative result of inspecting a process's cgroup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CgroupMembership {
    /// A single unit beneath the current user's user manager.
    Unit {
        /// Validated systemd unit name.
        name: String,
        /// Exact unified cgroup path.
        path: String,
    },
    /// A shared or nested cgroup that cannot identify an individual unit.
    Shared,
    /// Membership is unavailable or cannot be validated.
    Unknown,
}

fn read_proc(pid: i32, name: &str) -> io::Result<String> {
    let file = File::open(format!("/proc/{pid}/{name}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_PROC_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_PROC_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "proc file too large",
        ));
    }
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn invalid_data() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid process data")
}

fn stat(pid: i32) -> io::Result<(i32, u64)> {
    let data = read_proc(pid, "stat")?;
    let (head, rest) = data.rsplit_once(") ").ok_or_else(invalid_data)?;
    let (id, _) = head.split_once(" (").ok_or_else(invalid_data)?;
    if id.parse::<i32>().ok() != Some(pid) {
        return Err(invalid_data());
    }
    let fields: Vec<_> = rest.split_whitespace().take(20).collect();
    if fields.len() < 20 || matches!(fields[0], "Z" | "X" | "x") {
        return Err(invalid_data());
    }
    let parent = fields[1].parse().map_err(|_| invalid_data())?;
    let flags: u64 = fields[6].parse().map_err(|_| invalid_data())?;
    let start = fields[19].parse().map_err(|_| invalid_data())?;
    if flags & PF_KTHREAD != 0 {
        return Err(invalid_data());
    }
    Ok((parent, start))
}

/// Kernel start time of a live, non-kernel process: one bounded `stat` read. `None` when the
/// process is gone, a zombie, a kernel thread or not a valid identity.
#[must_use]
pub fn process_start_time(pid: i32) -> Option<u64> {
    if pid <= 1 {
        return None;
    }
    stat(pid).ok().map(|(_, start)| start)
}

fn uid(pid: i32) -> io::Result<u32> {
    let data = read_proc(pid, "status")?;
    data.lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|value| value.split_whitespace().next())
        .and_then(|value| value.parse().ok())
        .ok_or_else(invalid_data)
}

/// Read a same-user, non-kernel process identity, rejecting races and exited tasks.
pub fn read_identity(pid: i32) -> io::Result<ProcessIdentity> {
    if pid <= 1 {
        return Err(invalid_data());
    }
    let raw_pid = Pid::from_raw(pid).ok_or_else(invalid_data)?;
    let pidfd = pidfd_open(raw_pid, PidfdFlags::empty()).ok();
    let (_, start_time_ticks) = stat(pid)?;
    let uid = uid(pid)?;
    if uid != getuid().as_raw() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "different process user",
        ));
    }
    let identity = ProcessIdentity {
        pid,
        start_time_ticks,
        uid,
        pidfd,
    };
    if !same_process(&identity) {
        return Err(invalid_data());
    }
    Ok(identity)
}

/// Revalidate the process instance and, when present, its pidfd liveness.
#[must_use]
pub fn same_process(identity: &ProcessIdentity) -> bool {
    if identity.pid <= 1 || identity.uid != getuid().as_raw() {
        return false;
    }
    if !matches!(stat(identity.pid), Ok((_, start)) if start == identity.start_time_ticks)
        || !matches!(uid(identity.pid), Ok(user) if user == identity.uid)
    {
        return false;
    }
    if let Some(fd) = &identity.pidfd {
        let mut fds = [PollFd::new(fd, PollFlags::IN)];
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        return matches!(poll(&mut fds, Some(&timeout)), Ok(0));
    }
    true
}

fn valid_unit(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && (name.ends_with(".scope") || name.ends_with(".service"))
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":_.-\\@".contains(&byte))
        && !name.contains("..")
}

/// Eligible only for a proven launcher scope on a window that is not excluded. Anything else,
/// including an unproven unit, stays `Untouchable`, so policy never promotes it.
#[must_use]
pub fn classify_scope(unit: Option<&UnitId>, excluded: bool) -> MemberSafety {
    match unit {
        Some(unit) if !excluded && unit.manager == USER_MANAGER && is_app_scope(&unit.unit) => {
            MemberSafety::Eligible
        }
        _ => MemberSafety::Untouchable,
    }
}

/// Read a validated unified user-manager unit without claiming exclusive ownership.
#[must_use]
pub fn cgroup_membership(identity: &ProcessIdentity) -> CgroupMembership {
    if !same_process(identity) {
        return CgroupMembership::Unknown;
    }
    let Ok(data) = read_proc(identity.pid, "cgroup") else {
        return CgroupMembership::Unknown;
    };
    if !same_process(identity) {
        return CgroupMembership::Unknown;
    }
    let mut unified = data.lines().filter_map(|line| line.strip_prefix("0::"));
    let Some(path) = unified.next() else {
        return CgroupMembership::Unknown;
    };
    if unified.next().is_some() || !path.starts_with('/') {
        return CgroupMembership::Unknown;
    }
    let parts: Vec<_> = path.split('/').skip(1).collect();
    let user_slice = format!("user-{}.slice", identity.uid);
    let user_service = format!("user@{}.service", identity.uid);
    if parts.len() < 4
        || parts[0] != "user.slice"
        || parts[1] != user_slice
        || parts[2] != user_service
        || parts
            .iter()
            .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return CgroupMembership::Unknown;
    }
    let units: Vec<_> = parts[3..].iter().filter(|part| valid_unit(part)).collect();
    if units.len() != 1 || parts.last() != units.first().copied() {
        return CgroupMembership::Shared;
    }
    CgroupMembership::Unit {
        name: (*units[0]).to_owned(),
        path: path.to_owned(),
    }
}

/// Whether a unit name is a launcher-created application scope (`flamewm-app-*.scope`).
#[must_use]
pub fn is_app_scope(name: &str) -> bool {
    name.starts_with("flamewm-app-") && name.ends_with(".scope")
}

/// The launcher scope a same-user process sits in alone, as `(unit name, exact cgroup path)`.
///
/// Any other unit, a shared cgroup or an unproven identity yields `None`. The identity is read
/// once per call, so callers must cache the result rather than call this per event.
#[must_use]
pub fn launcher_scope(pid: i32) -> Option<(String, String)> {
    let identity = read_identity(pid).ok()?;
    match cgroup_membership(&identity) {
        CgroupMembership::Unit { name, path } if is_app_scope(&name) => Some((name, path)),
        _ => None,
    }
}

/// The verified launcher unit of a process, or `None` when its membership is unproven.
///
/// `generation` is always zero because this module reads no unit-incarnation identity: there is
/// no systemd invocation id and the cgroup path is not stat'd, so any nonzero value would be
/// invented rather than observed. Reuse of a launcher scope is instead bounded by its name,
/// `flamewm-app-<compositor pid>-<sequence>.scope`, plus the exact unified cgroup path: a name can
/// recur only after the compositor pid wraps within one boot. Consumers that need to tell two
/// incarnations apart must not rely on `generation`; they must compare a live incarnation fact.
#[must_use]
pub fn window_unit(pid: i32) -> Option<UnitId> {
    launcher_scope(pid).map(|(unit, cgroup_identity)| UnitId {
        manager: USER_MANAGER.to_owned(),
        unit,
        cgroup_identity,
        generation: 0,
    })
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Whether an application id is outside resource control: a protected system or shell helper, or
/// an id the user listed in game-mode exclusions. An empty id is excluded, so it fails closed.
#[must_use]
pub fn app_excluded(app_id: &str, user_exclusions: &[String]) -> bool {
    let app_id = app_id.trim();
    app_id.is_empty()
        || PROTECTED_APP_IDS
            .iter()
            .any(|id| app_id.eq_ignore_ascii_case(id))
        || PROTECTED_APP_FAMILIES
            .iter()
            .any(|family| starts_with_ignore_case(app_id, family))
        || user_listed(app_id, user_exclusions)
}

/// Whether an application id is listed in the user's game-mode exclusions. Only the list counts:
/// a protected id is vetoed from control but its fullscreen window still drives game mode.
#[must_use]
pub fn user_listed(app_id: &str, user_exclusions: &[String]) -> bool {
    let app_id = app_id.trim();
    user_exclusions.iter().any(|entry| {
        let entry = entry.trim();
        !entry.is_empty() && entry.eq_ignore_ascii_case(app_id)
    })
}

/// Walk at most sixteen same-user ancestors for a new association, stopping on uncertainty.
#[must_use]
pub fn lineage(identity: &ProcessIdentity) -> Vec<ProcessIdentity> {
    let mut result = Vec::new();
    if !same_process(identity) {
        return result;
    }
    for _ in 0..MAX_LINEAGE_DEPTH {
        let current = match result.last() {
            Some(parent) => parent,
            None => identity,
        };
        let Ok((parent, start)) = stat(current.pid) else {
            break;
        };
        if start != current.start_time_ticks || parent <= 1 || parent == current.pid {
            break;
        }
        let Ok(ancestor) = read_identity(parent) else {
            break;
        };
        if ancestor.start_time_ticks > current.start_time_ticks
            || !same_process(current)
            || !matches!(stat(current.pid), Ok((observed_parent, start))
                if observed_parent == parent && start == current.start_time_ticks)
        {
            break;
        }
        result.push(ancestor);
    }
    result
}
