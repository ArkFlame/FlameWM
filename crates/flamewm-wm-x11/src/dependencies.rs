//! Inventory of external programs that `FlameWM` runs or probes, with one missing-dependency log
//! format and the install hint per distribution. `flamewm-session --check` reports this same list
//! as OK, WARN (degraded) or FAIL (blocking), so the report and the runtime never disagree.
//!
//! Absence is never a panic or a hang. A missing program is a logged degradation with a named
//! user-visible effect; `Blocking` is reserved for a program without which the session cannot run.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::startup_safety::say;

/// What a missing program costs the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Impact {
    /// Session keeps running with less integration (reported as WARN).
    Degraded,
    /// Session cannot start without it (reported as FAIL).
    Blocking,
}

/// One external program, who uses it, what its absence costs, and where to get it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dependency {
    pub name: &'static str,
    pub used_by: &'static str,
    pub impact: Impact,
    pub effect: &'static str,
    pub apt: &'static str,
    pub pacman: &'static str,
    pub dnf: &'static str,
}

/// Every external program on a startup or session path. Keep this list in step with the code:
/// a new `Command::new("…")` on a startup path gets an entry here.
pub const INVENTORY: &[Dependency] = &[
    Dependency {
        name: "xrandr",
        used_by: "flamewm-session: saved monitor order restore",
        impact: Impact::Degraded,
        effect: "saved monitor order is not restored; outputs keep their current layout",
        apt: "x11-xserver-utils",
        pacman: "xorg-xrandr",
        dnf: "xrandr",
    },
    Dependency {
        name: "busctl",
        used_by: "flamewm-session: systemd user environment snapshot",
        impact: Impact::Degraded,
        effect: "systemd user services are not given the session environment; portal activation may see stale DISPLAY",
        apt: "systemd",
        pacman: "systemd",
        dnf: "systemd",
    },
    Dependency {
        name: "systemctl",
        used_by: "flamewm-session: systemd user environment snapshot",
        impact: Impact::Degraded,
        effect: "systemd user environment is not synchronized; portal activation may see stale DISPLAY",
        apt: "systemd",
        pacman: "systemd",
        dnf: "systemd",
    },
    Dependency {
        name: "dbus-update-activation-environment",
        used_by: "flamewm-session: D-Bus activation environment sync",
        impact: Impact::Degraded,
        effect: "D-Bus activated services may see stale KDE identity and DISPLAY",
        apt: "dbus-x11",
        pacman: "dbus",
        dnf: "dbus-x11",
    },
    Dependency {
        name: "gnome-keyring-daemon",
        used_by: "flamewm-session: Secret Service keyring start",
        impact: Impact::Degraded,
        effect: "no Secret Service; browsers and apps use their own credential store",
        apt: "gnome-keyring",
        pacman: "gnome-keyring",
        dnf: "gnome-keyring",
    },
    Dependency {
        name: "xsetroot",
        used_by: "flamewm-session: plain background fallback",
        impact: Impact::Degraded,
        effect: "no plain background fallback when the desktop does not start",
        apt: "x11-xserver-utils",
        pacman: "xorg-xsetroot",
        dnf: "xsetroot",
    },
    Dependency {
        name: "xmessage",
        used_by: "flamewm-session: startup failure dialog",
        impact: Impact::Degraded,
        effect: "startup failure notices go only to the session log",
        apt: "x11-utils",
        pacman: "xorg-xmessage",
        dnf: "xmessage",
    },
    Dependency {
        name: "xdg-open",
        used_by: "flamewm-wm-x11: open URLs and folders from the shell",
        impact: Impact::Degraded,
        effect: "open-link and open-folder actions do nothing (logged)",
        apt: "xdg-utils",
        pacman: "xdg-utils",
        dnf: "xdg-utils",
    },
    Dependency {
        name: "sh",
        used_by: "flamewm-session: failure dialog launcher",
        impact: Impact::Degraded,
        effect: "startup failure dialog is not shown; the session log still records it",
        apt: "dash",
        pacman: "bash",
        dnf: "bash",
    },
];

/// Look up a dependency by its program name.
#[must_use]
pub fn find(name: &str) -> Option<&'static Dependency> {
    INVENTORY.iter().find(|dependency| dependency.name == name)
}

/// Whether `name` is an executable regular file in one of the directories of `path_var`. Pure:
/// the caller supplies the `PATH`, so an empty or missing `PATH` is testable without touching the
/// process environment.
#[must_use]
pub fn which_in(name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let path_var = path_var?;
    std::env::split_paths(path_var)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Process-wide availability cache keyed by program name. A program is probed once per process;
/// the session does not install packages, so a later answer would not differ.
fn cache() -> &'static Mutex<HashMap<String, bool>> {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Cached availability of `name` on the current `PATH`. A poisoned cache lock is recovered, not
/// propagated, so a panic elsewhere cannot turn every later probe into a panic.
#[must_use]
pub fn available(name: &str) -> bool {
    let mut cache = cache().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = cache.get(name) {
        return *known;
    }
    let found = which_in(name, std::env::var_os("PATH").as_deref()).is_some();
    cache.insert(name.to_owned(), found);
    found
}

/// The one log line for a missing dependency. Stable format for grep and for the doctor.
#[must_use]
pub fn missing_line(dependency: &Dependency) -> String {
    format!(
        "FLAMEWM-DEP name={} status=missing effect={}",
        dependency.name, dependency.effect
    )
}

/// Install hint for one distribution family: `apt`, `pacman` or `dnf`.
#[must_use]
pub fn install_hint(dependency: &Dependency) -> String {
    format!(
        "apt: {}, pacman: {}, dnf: {}",
        dependency.apt, dependency.pacman, dependency.dnf
    )
}

/// Logs the `FLAMEWM-DEP` line once per process per dependency and returns whether it was written.
pub fn log_missing_once(dependency: &Dependency) -> bool {
    static LOGGED: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let logged = LOGGED.get_or_init(|| Mutex::new(HashSet::new()));
    let fresh = logged
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(dependency.name);
    if fresh {
        say(&missing_line(dependency));
    }
    fresh
}

/// Checks every dependency that is present on `path_var`. Returns the names that are missing.
/// Pure and used by tests; the runtime path uses [`available`].
#[must_use]
pub fn missing_on(path_var: Option<&OsStr>) -> Vec<&'static str> {
    INVENTORY
        .iter()
        .filter(|dependency| which_in(dependency.name, path_var).is_none())
        .map(|dependency| dependency.name)
        .collect()
}

/// Joins a `PATH` value for tests that need a multi-directory search path.
#[must_use]
pub fn joined_path(directories: &[&Path]) -> OsString {
    std::env::join_paths(directories).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_path_finds_nothing() {
        assert_eq!(which_in("sh", Some(OsStr::new(""))), None);
    }

    #[test]
    fn a_missing_path_variable_finds_nothing() {
        assert_eq!(which_in("sh", None), None);
    }

    #[test]
    fn an_empty_program_name_is_never_found() {
        assert_eq!(which_in("", Some(OsStr::new("/bin:/usr/bin"))), None);
    }

    #[test]
    fn an_empty_path_reports_every_inventory_entry_missing() {
        let missing = missing_on(Some(OsStr::new("")));
        assert_eq!(missing.len(), INVENTORY.len());
    }

    #[test]
    fn a_present_program_is_found_on_a_real_path() {
        // `/bin/sh` exists on every supported system; the probe must find it on a real PATH.
        let found = which_in("sh", Some(OsStr::new("/usr/bin:/bin")));
        assert!(found.is_some(), "sh should be on /usr/bin or /bin");
    }

    #[test]
    fn a_non_executable_file_is_not_found() {
        let dir = std::env::temp_dir().join(format!("flamewm-dep-noexec-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("flamewm-not-executable");
        let _ = std::fs::write(&file, b"data");
        let path = joined_path(&[dir.as_path()]);
        assert_eq!(which_in("flamewm-not-executable", Some(&path)), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_line_has_the_stable_grep_format() {
        let dependency = find("xrandr").expect("xrandr is inventoried");
        let line = missing_line(dependency);
        assert!(line.starts_with("FLAMEWM-DEP name=xrandr status=missing effect="));
        assert!(line.ends_with(dependency.effect));
    }

    #[test]
    fn every_entry_names_an_install_hint_for_each_distribution() {
        for dependency in INVENTORY {
            assert!(!dependency.apt.is_empty(), "{} apt", dependency.name);
            assert!(!dependency.pacman.is_empty(), "{} pacman", dependency.name);
            assert!(!dependency.dnf.is_empty(), "{} dnf", dependency.name);
            assert!(install_hint(dependency).contains("apt: "));
        }
    }

    #[test]
    fn inventory_names_are_unique() {
        let mut names: Vec<&str> = INVENTORY.iter().map(|dependency| dependency.name).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len());
    }

    #[test]
    fn no_inventory_entry_blocks_the_session_by_default() {
        // Blocking is reserved; the only fatal check is the window manager binary itself.
        assert!(
            INVENTORY
                .iter()
                .all(|dependency| dependency.impact == Impact::Degraded)
        );
    }
}
