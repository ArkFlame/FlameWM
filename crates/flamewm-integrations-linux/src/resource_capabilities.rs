//! Observes which resource capabilities this host can provide, from bounded kernel and systemd
//! state reads.
//!
//! Anything missing, unreadable, oversized or unrecognised reports the capability as unsupported,
//! so the supervisor fails closed. The systemd version is not read here: the D-Bus probe in
//! `resource_systemd_backend` fills it in once the manager answers.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::FileTypeExt;
use std::path::{Component, Path, PathBuf};

use crate::resource_backend::{Capabilities, Unsupported};

const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const CGROUP_CONTROLLERS: &str = "cgroup.controllers";
const SUBTREE_CONTROL: &str = "cgroup.subtree_control";
const SELF_CGROUP: &str = "/proc/self/cgroup";
/// The cgroup v2 entry in `/proc/self/cgroup` is the only line with hierarchy id 0.
const UNIFIED_PREFIX: &str = "0::";
const RUNTIME_DIR_ENV: &str = "XDG_RUNTIME_DIR";
const RUNTIME_ROOT: &str = "/run/user";
const SYSTEMD_PRIVATE_SOCKET: &str = "systemd/private";
const BUS_SOCKET: &str = "bus";
const CPU_CONTROLLER: &str = "cpu";
/// Largest kernel or proc file this module will read.
const READ_LIMIT: u64 = 64 * 1024;

/// Probes the host and returns what it can actually provide.
#[must_use]
pub fn probe() -> Capabilities {
    let uid = rustix::process::getuid().as_raw();
    let group = self_unified_group();
    let root_controllers = read_bounded(&Path::new(CGROUP_ROOT).join(CGROUP_CONTROLLERS)).is_some();
    let delegated = group
        .as_deref()
        .and_then(|group| user_manager_dir(group, uid))
        .and_then(|dir| read_bounded(&dir.join(SUBTREE_CONTROL)))
        .is_some_and(|text| has_token(&text, CPU_CONTROLLER));
    Capabilities {
        manager: gate(runtime_socket_present(uid)),
        cgroup_v2: gate(group.is_some() && root_controllers),
        delegated_cpu: gate(delegated),
        systemd_version: None,
    }
}

fn gate(available: bool) -> Result<(), Unsupported> {
    if available {
        Ok(())
    } else {
        Err(Unsupported::BackendUnavailable)
    }
}

/// Reads a file of at most `READ_LIMIT` bytes as UTF-8, or returns `None`.
fn read_bounded(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut text = String::new();
    file.take(READ_LIMIT + 1).read_to_string(&mut text).ok()?;
    (u64::try_from(text.len()).ok()? <= READ_LIMIT).then_some(text)
}

/// Returns the unified (cgroup v2) path of this process, relative to the cgroup root.
fn self_unified_group() -> Option<String> {
    read_bounded(Path::new(SELF_CGROUP))?
        .lines()
        .find_map(|line| line.strip_prefix(UNIFIED_PREFIX))
        .map(str::to_owned)
}

/// Maps this process's cgroup onto its `user@UID.service` directory, when it lives under one.
fn user_manager_dir(group: &str, uid: u32) -> Option<PathBuf> {
    let marker = format!("user@{uid}.service");
    let mut path = PathBuf::from(CGROUP_ROOT);
    for component in Path::new(group).components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                path.push(name);
                if name == marker.as_str() {
                    return Some(path);
                }
            }
            Component::Prefix(_) | Component::CurDir | Component::ParentDir => return None,
        }
    }
    None
}

/// Whether the user's systemd manager or its session bus socket is listening.
fn runtime_socket_present(uid: u32) -> bool {
    let runtime = std::env::var_os(RUNTIME_DIR_ENV)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| PathBuf::from(RUNTIME_ROOT).join(uid.to_string()));
    [SYSTEMD_PRIVATE_SOCKET, BUS_SOCKET]
        .iter()
        .any(|socket| is_socket(&runtime.join(socket)))
}

fn is_socket(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

/// Whether `token` appears as a whole whitespace-separated word in `text`.
fn has_token(text: &str, token: &str) -> bool {
    text.split_whitespace().any(|word| word == token)
}
