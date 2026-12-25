//! The Plasma identity for D-Bus services activated through systemd.
//!
//! A D-Bus service with `SystemdService=` starts through the user manager, which passes it the
//! manager's activation environment. That environment names `FlameWM`, because portal routing
//! depends on that name, so the service would pick the wrong secret store. For each such unit this
//! module writes a runtime drop-in under `$XDG_RUNTIME_DIR/systemd/user.control/`, the manager's
//! dynamic configuration directory, that sets the identity `app_identity` gives launches. The
//! manager reads it after a reload, and the session removes every drop-in it wrote when it ends.
//!
//! Services without `SystemdService=` are started by dbus-daemon, which reads service files only
//! from its configured directories, never from the runtime directory. They keep the activation
//! identity. An override for them would need a user file or a bus configuration change, so they
//! stay a stated gap.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

/// The system directories dbus-daemon reads its service files from.
pub const SERVICE_DIRS: [&str; 2] = [
    "/usr/share/dbus-1/services",
    "/usr/local/share/dbus-1/services",
];

const DROP_IN_FILE: &str = "flamewm-identity.conf";
const MARKER: &str = "# Written by FlameWM for this session; removed when the session ends.";
/// A service file is a few hundred bytes; a huge one is not read whole.
const MAX_SERVICE_BYTES: u64 = 256 * 1024;

/// Makes the drop-ins under `runtime` match this session: with `identity`, one per
/// `SystemdService=` unit named in `service_dirs`; without it, none. Returns whether anything
/// changed, so the caller reloads the user manager only when it has to.
pub fn sync(
    runtime: &Path,
    identity: Option<&[(&str, &str)]>,
    service_dirs: &[&Path],
) -> io::Result<bool> {
    let control = control_dir(runtime);
    let mut changed = remove_ours(&control)?;
    let Some(identity) = identity else {
        return Ok(changed);
    };
    let text = drop_in_text(identity);
    for unit in units_needing_identity(service_dirs) {
        let dir = control.join(format!("{unit}.d"));
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(DROP_IN_FILE), &text)?;
        changed = true;
    }
    Ok(changed)
}

/// Removes every drop-in this module wrote under `runtime`. Returns whether any was removed.
pub fn remove(runtime: &Path) -> io::Result<bool> {
    remove_ours(&control_dir(runtime))
}

/// The `SystemdService=` units named by the service files in `service_dirs`, minus the units
/// that keep their own identity.
#[must_use]
pub fn units_needing_identity(service_dirs: &[&Path]) -> BTreeSet<String> {
    let mut units = BTreeSet::new();
    let mut protected = BTreeSet::new();
    for dir in service_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            if path.extension() != Some(OsStr::new("service")) {
                continue;
            }
            let Ok(text) = read_capped(&path) else {
                continue;
            };
            if let Some(unit) = systemd_service(&text) {
                if excluded(unit) || portal_service(&text) {
                    protected.insert(unit.to_owned());
                } else {
                    units.insert(unit.to_owned());
                }
            }
        }
    }
    // A unit may be named by several D-Bus service files. A portal alias must
    // protect the unit even if another file names it as an ordinary service.
    units.retain(|unit| !protected.contains(unit));
    units
}

/// The `SystemdService=` unit a D-Bus service file names, when it is a plausible unit name.
#[must_use]
pub fn systemd_service(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("SystemdService="))
        .map(str::trim)
        .filter(|unit| valid_unit(unit))
}

/// Portal units route by FlameWM's name, and FlameWM's own units must keep theirs. Matched by
/// prefix: a distribution-specific portal such as `plasma-xdg-desktop-portal-kde` is caught by its
/// D-Bus `Name=` in [`portal_service`], not by a substring of its unit name.
fn excluded(unit: &str) -> bool {
    unit.starts_with("xdg-desktop-portal") || unit.starts_with("flamewm")
}

/// Portal backends can use distribution-specific unit names, such as
/// `plasma-xdg-desktop-portal-kde.service` or an unrelated alias. The bus name
/// identifies the portal even when the unit name does not.
fn portal_service(text: &str) -> bool {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("Name="))
        .map(str::trim)
        .is_some_and(|name| {
            name.starts_with("org.freedesktop.portal.")
                || name.starts_with("org.freedesktop.impl.portal.")
        })
}

/// A unit file name with no path separator, so a drop-in directory cannot leave the control dir.
fn valid_unit(unit: &str) -> bool {
    unit.strip_suffix(".service")
        .is_some_and(|stem| !stem.is_empty())
        && unit
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"@._-:".contains(&byte))
}

fn control_dir(runtime: &Path) -> PathBuf {
    runtime.join("systemd").join("user.control")
}

fn drop_in_text(identity: &[(&str, &str)]) -> String {
    let mut text = format!("{MARKER}\n[Service]\n");
    for (key, value) in identity {
        // Writing to a String cannot fail.
        let _ = writeln!(text, "Environment={key}={value}");
    }
    text
}

/// Removes this module's drop-ins from `control` and their directories once empty.
fn remove_ours(control: &Path) -> io::Result<bool> {
    let entries = match fs::read_dir(control) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut changed = false;
    for entry in entries {
        let dir = entry?.path();
        let file = dir.join(DROP_IN_FILE);
        if !read_capped(&file).is_ok_and(|text| text.starts_with(MARKER)) {
            continue;
        }
        fs::remove_file(&file)?;
        // Only an empty directory goes; anything else a manager or user put there stays.
        let _ = fs::remove_dir(&dir);
        changed = true;
    }
    Ok(changed)
}

fn read_capped(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    fs::File::open(path)?
        .take(MAX_SERVICE_BYTES)
        .read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: [(&str, &str); 3] = [
        ("XDG_CURRENT_DESKTOP", "KDE"),
        ("KDE_FULL_SESSION", "true"),
        ("KDE_SESSION_VERSION", "6"),
    ];

    /// A fresh directory under the test's temp root; the caller removes it.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-unit-identity-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn reads_only_plausible_systemd_service_lines() {
        assert_eq!(
            systemd_service("[D-BUS Service]\nName=org.kde.x\nSystemdService=kwalletd.service\n"),
            Some("kwalletd.service")
        );
        assert_eq!(systemd_service("Exec=/usr/bin/x\n"), None);
        assert_eq!(systemd_service("SystemdService=../evil.service\n"), None);
        assert_eq!(systemd_service("SystemdService=x.socket\n"), None);
        assert_eq!(systemd_service("SystemdService=.service\n"), None);
    }

    #[test]
    fn portal_and_flamewm_units_keep_their_own_identity() {
        assert!(excluded("xdg-desktop-portal-kde.service"));
        assert!(excluded("xdg-desktop-portal.service"));
        assert!(excluded("flamewm-explorer.service"));
        // A substring is not a portal: only the unit prefix or the D-Bus Name= identifies one.
        assert!(!excluded("plasma-xdg-desktop-portal-kde.service"));
        assert!(!excluded("myapp-xdg-desktop-portal-shim.service"));
        assert!(!excluded("kwalletd6.service"));
        assert!(!excluded("org.kde.secretprompter.service"));
        assert!(portal_service("Name=org.freedesktop.portal.Desktop\n"));
        assert!(portal_service(
            "Name=org.freedesktop.impl.portal.desktop.kde\n"
        ));
        assert!(!portal_service("Name=org.kde.kwalletd6\n"));
    }

    #[test]
    fn portal_unit_aliases_never_receive_a_desktop_identity_override() {
        let root = scratch("portal-alias");
        let services = root.join("services");
        fs::create_dir_all(&services).expect("services");
        for (file, name, unit) in [
            (
                "portal",
                "org.freedesktop.impl.portal.desktop.kde",
                "plasma-xdg-desktop-portal-kde.service",
            ),
            ("alias", "org.example.PortalAlias", "shared-backend.service"),
            (
                "backend",
                "org.freedesktop.impl.portal.desktop.example",
                "shared-backend.service",
            ),
            ("wallet", "org.kde.kwalletd6", "kwalletd6.service"),
        ] {
            fs::write(
                services.join(format!("{file}.service")),
                format!("[D-BUS Service]\nName={name}\nSystemdService={unit}\n"),
            )
            .expect("service");
        }
        assert_eq!(
            units_needing_identity(&[services.as_path()]),
            BTreeSet::from(["kwalletd6.service".to_owned()])
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn writes_one_drop_in_per_unit_and_removes_only_its_own_on_end() {
        let root = scratch("sync");
        let services = root.join("services");
        let runtime = root.join("runtime");
        fs::create_dir_all(&services).expect("services");
        fs::write(
            services.join("org.kde.kwalletd6.service"),
            "[D-BUS Service]\nName=org.kde.kwalletd6\nSystemdService=plasma-kwallet.service\n",
        )
        .expect("service");
        fs::write(
            services.join("org.freedesktop.portal.Desktop.service"),
            "[D-BUS Service]\nSystemdService=xdg-desktop-portal.service\n",
        )
        .expect("portal");
        let dirs = [services.as_path()];

        assert!(sync(&runtime, Some(&IDENTITY), &dirs).expect("sync"));
        let drop_in = control_dir(&runtime)
            .join("plasma-kwallet.service.d")
            .join(DROP_IN_FILE);
        let text = fs::read_to_string(&drop_in).expect("drop-in");
        assert!(text.starts_with(MARKER));
        assert!(text.contains("Environment=XDG_CURRENT_DESKTOP=KDE\n"));
        assert!(text.contains("Environment=KDE_SESSION_VERSION=6\n"));
        assert!(
            !control_dir(&runtime)
                .join("xdg-desktop-portal.service.d")
                .exists()
        );

        // Someone else's drop-in in the same directory survives the session end.
        let foreign = control_dir(&runtime).join("plasma-kwallet.service.d/other.conf");
        fs::write(&foreign, "[Service]\n").expect("foreign");
        assert!(remove(&runtime).expect("remove"));
        assert!(!drop_in.exists());
        assert!(foreign.exists());
        assert!(!remove(&runtime).expect("second remove"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_session_without_a_wallet_removes_leftovers_and_writes_nothing() {
        let root = scratch("leftover");
        let runtime = root.join("runtime");
        let stale = control_dir(&runtime).join("old.service.d");
        fs::create_dir_all(&stale).expect("stale dir");
        fs::write(stale.join(DROP_IN_FILE), drop_in_text(&IDENTITY)).expect("stale");

        assert!(sync(&runtime, None, &[]).expect("sync"));
        assert!(!stale.join(DROP_IN_FILE).exists());
        assert!(!stale.exists());
        assert!(!sync(&runtime, None, &[]).expect("noop"));
        let _ = fs::remove_dir_all(&root);
    }
}
