//! Session-scoped KDE application compatibility without impersonating a Plasma session.
//!
//! KDE as a global XDG desktop identity allows KDE-only display managers to
//! activate and race `FlameWM`'s own `XRandR` authority. Keep the session `FlameWM`,
//! borrow only MIME defaults and Brave's wallet backend on application launch.
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn installed(executable: &Path) -> bool {
    executable
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Mode every owned file is written with (`OpenOptions::mode` below). An identical file must carry
/// it too, or the skip would leave a wrong mode in place that a rewrite would have repaired.
const OWNED_FILE_MODE: u32 = 0o600;

/// True only when `path` is a regular, non-symlink file of exactly `contents.len()` bytes with
/// mode 0600 and identical bytes. The metadata checks come first and bound the read.
fn owned_file_matches(path: &Path, contents: &str) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file()
        || meta.len() != contents.len() as u64
        || meta.permissions().mode() & 0o777 != OWNED_FILE_MODE
    {
        return false;
    }
    // Bounded, regular-file-only read: the stat above can be raced by a swap.
    flamewm_api::safe_config::read_bounded(path)
        .is_ok_and(|existing| existing == contents.as_bytes())
}

fn atomic_owned_file(path: &Path, contents: &str) -> Result<(), String> {
    // Identical bytes with the owned mode: skip write, fsync and rename. Anything else rewrites.
    if owned_file_matches(path, contents) {
        return Ok(());
    }
    let parent = path.parent().ok_or("invalid compatibility destination")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)
        .map_err(|e| e.to_string())?;
    let outcome = file
        .write_all(contents.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&temp, path));
    if outcome.is_err() {
        let _ = fs::remove_file(&temp);
    }
    outcome.map_err(|e| e.to_string())
}

fn defaults_from_kde(text: &str) -> BTreeMap<String, String> {
    let mut in_defaults = false;
    let mut defaults = BTreeMap::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            in_defaults = line == "[Default Applications]";
        } else if in_defaults
            && !line.starts_with('#')
            && !line.starts_with(';')
            && let Some((mime, apps)) = line.split_once('=')
        {
            let (mime, apps) = (mime.trim(), apps.trim());
            if mime.contains('/') && !mime.contains(char::is_whitespace) && !apps.is_empty() {
                defaults
                    .entry(mime.to_owned())
                    .or_insert_with(|| apps.to_owned());
            }
        }
    }
    defaults
}

fn associations_from_kde(text: &str) -> BTreeMap<(String, String), Vec<String>> {
    let mut section = "";
    let mut associations = BTreeMap::<(String, String), Vec<String>>::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            section = match line {
                "[Added Associations]" | "[Removed Associations]" => line,
                _ => "",
            };
            continue;
        }
        if section.is_empty() || line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((mime, ids)) = line.split_once('=') else {
            continue;
        };
        let mime = mime.trim();
        if !mime.contains('/') || mime.contains(char::is_whitespace) {
            continue;
        }
        let apps = associations
            .entry((section.to_owned(), mime.to_owned()))
            .or_default();
        for id in ids
            .split(';')
            .map(str::trim)
            .filter(|id| id.ends_with(".desktop") && !id.contains(char::is_whitespace))
        {
            if !apps.iter().any(|old| old == id) {
                apps.push(id.to_owned());
            }
        }
    }
    associations
}

/// KDE desktop-specific defaults can live in user config, site config or
/// distribution application data. Higher-priority entries win, exactly as in
/// the MIME Apps lookup order; never copy host KDE settings into the user file.
fn kde_mime_defaults(
    config_home: &Path,
    data_home: &Path,
    config_dirs: &[PathBuf],
    data_dirs: &[PathBuf],
) -> BTreeMap<String, String> {
    let paths = std::iter::once(config_home.join("kde-mimeapps.list"))
        .chain(config_dirs.iter().map(|dir| dir.join("kde-mimeapps.list")))
        .chain(std::iter::once(
            data_home.join("applications/kde-mimeapps.list"),
        ))
        .chain(
            data_dirs
                .iter()
                .map(|dir| dir.join("applications/kde-mimeapps.list")),
        );
    let mut merged = BTreeMap::new();
    for path in paths {
        if let Ok(contents) = flamewm_api::safe_config::read_text(&path) {
            for (mime, apps) in defaults_from_kde(&contents) {
                merged.entry(mime).or_insert(apps);
            }
        }
    }
    merged
}

fn kde_mime_associations(
    config_home: &Path,
    data_home: &Path,
    config_dirs: &[PathBuf],
    data_dirs: &[PathBuf],
) -> BTreeMap<(String, String), Vec<String>> {
    let paths = std::iter::once(config_home.join("kde-mimeapps.list"))
        .chain(config_dirs.iter().map(|dir| dir.join("kde-mimeapps.list")))
        .chain(std::iter::once(
            data_home.join("applications/kde-mimeapps.list"),
        ))
        .chain(
            data_dirs
                .iter()
                .map(|dir| dir.join("applications/kde-mimeapps.list")),
        );
    let mut merged = BTreeMap::<(String, String), Vec<String>>::new();
    for path in paths {
        if let Ok(contents) = flamewm_api::safe_config::read_text(&path) {
            for (key, ids) in associations_from_kde(&contents) {
                let existing = merged.entry(key).or_default();
                for id in ids {
                    if existing.contains(&id) {
                        continue;
                    }
                    // KDE's first file wins ordering; lower-priority IDs remain
                    // available in Open With without changing the default.
                    existing.push(id);
                }
            }
        }
    }
    merged
}

fn user_removed_associations(
    config_home: &Path,
    config_dirs: &[PathBuf],
    data_home: &Path,
    data_dirs: &[PathBuf],
) -> BTreeMap<String, Vec<String>> {
    let paths = std::iter::once(config_home.join("mimeapps.list"))
        .chain(config_dirs.iter().map(|dir| dir.join("mimeapps.list")))
        .chain(std::iter::once(
            data_home.join("applications/mimeapps.list"),
        ))
        .chain(
            data_dirs
                .iter()
                .map(|dir| dir.join("applications/mimeapps.list")),
        );
    let mut removed = BTreeMap::<String, Vec<String>>::new();
    for path in paths {
        if let Ok(contents) = flamewm_api::safe_config::read_text(&path) {
            for ((section, mime), ids) in associations_from_kde(&contents) {
                if section != "[Removed Associations]" {
                    continue;
                }
                let current = removed.entry(mime).or_default();
                for id in ids {
                    if !current.contains(&id) {
                        current.push(id);
                    }
                }
            }
        }
    }
    removed
}

fn desktop_id_installed(data_dirs: &[PathBuf], desktop_id: &str) -> bool {
    data_dirs
        .iter()
        .any(|dir| dir.join("applications").join(desktop_id).is_file())
}

fn mime_defaults(mut defaults: BTreeMap<String, String>, data_dirs: &[PathBuf]) -> String {
    defaults.retain(|_, apps| {
        let installed = apps
            .split(';')
            .filter(|id| !id.is_empty() && desktop_id_installed(data_dirs, id))
            .collect::<Vec<_>>();
        if installed.is_empty() {
            return false;
        }
        *apps = format!("{};", installed.join(";"));
        true
    });
    for (mime, candidates) in [
        ("text/plain", &["org.kde.kate.desktop", "kate.desktop"][..]),
        (
            "video/mp4",
            &[
                "org.kde.haruna.desktop",
                "org.kde.dragonplayer.desktop",
                "vlc.desktop",
                "mpv.desktop",
            ][..],
        ),
    ] {
        // KDE can retain defaults for applications that were uninstalled.
        // Keep its preference order, but never shadow an installed fallback
        // with a stale entry that sends Dolphin to Open With.
        let installed = defaults
            .get(mime)
            .map(|apps| {
                apps.split(';')
                    .filter(|id| !id.is_empty() && desktop_id_installed(data_dirs, id))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !installed.is_empty() {
            defaults.insert(mime.to_owned(), format!("{};", installed.join(";")));
        } else if let Some(id) = candidates
            .iter()
            .find(|id| desktop_id_installed(data_dirs, id))
        {
            defaults.insert(mime.to_owned(), format!("{id};"));
        } else {
            defaults.remove(mime);
        }
    }
    // Explorer is the session default; an explicit user mimeapps.list choice still wins.
    if desktop_id_installed(data_dirs, "flamewm-explorer.desktop") {
        defaults.insert(
            "inode/directory".to_owned(),
            "flamewm-explorer.desktop;".to_owned(),
        );
    }
    let mut text = String::from(
        "# Generated fallback. User ~/.config/mimeapps.list always has precedence.\n[Default Applications]\n",
    );
    for (mime, apps) in defaults {
        text.push_str(&format!("{mime}={apps}\n"));
    }
    text
}

fn mime_associations(
    associations: BTreeMap<(String, String), Vec<String>>,
    data_dirs: &[PathBuf],
    protected_removals: &BTreeMap<String, Vec<String>>,
) -> String {
    let mut removed = protected_removals.clone();
    for ((section, mime), ids) in &associations {
        if section != "[Removed Associations]" {
            continue;
        }
        let current = removed.entry(mime.clone()).or_default();
        for id in ids {
            if !current.contains(id) {
                current.push(id.clone());
            }
        }
    }
    let mut text = String::new();
    for section in ["[Added Associations]", "[Removed Associations]"] {
        let entries = associations
            .iter()
            .filter(|((kind, _), _)| kind == section)
            .collect::<Vec<_>>();
        if entries.is_empty() {
            continue;
        }
        text.push_str(section);
        text.push('\n');
        for ((_, mime), ids) in entries {
            let ids = ids
                .iter()
                .filter(|id| {
                    section == "[Removed Associations]"
                        || (!removed.get(mime).is_some_and(|list| list.contains(id))
                            && desktop_id_installed(data_dirs, id))
                })
                .cloned()
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                text.push_str(mime);
                text.push('=');
                text.push_str(&ids.join(";"));
                text.push_str(";\n");
            }
        }
    }
    text
}

use flamewm_session_core::CHROMIUM_DESKTOP_IDS;
const BRAVE_OVERLAY_MARKER: &str =
    "# Generated by FlameWM session compatibility; original Brave entries remain untouched.";

/// Guard browser actions when a wallet generation is known or explicitly
/// requested. Preserve field codes, profile selection and Exec flags.
/// An absent version leaves unqualified actions untouched.
fn browser_desktop_entry(original: &str, version: Option<&str>) -> String {
    use flamewm_session_core::{
        BrowserPasswordStore as Store, browser_password_store, explicit_desktop_identity,
        tokenize_exec, unescape_string_value,
    };
    let mut result = format!("{BRAVE_OVERLAY_MARKER}\n");
    for line in original.lines() {
        if let Some(exec) = line.strip_prefix("Exec=") {
            // Decode the Exec words as the launcher will; an unparseable Exec is ambiguous.
            let words = tokenize_exec(&unescape_string_value(exec)).ok();
            let (store, explicit_desktop) = match &words {
                Some(words) => (
                    browser_password_store(words.iter().skip(1).map(String::as_str)),
                    explicit_desktop_identity(words.iter().map(String::as_str)),
                ),
                None => (Store::Ambiguous, false),
            };
            let (selected, preserve_desktop) = match store {
                Store::KWallet5 => (Some("5"), true),
                Store::KWallet6 => (Some("6"), true),
                Store::Ambiguous => (Some("unknown"), true),
                Store::Other => (None, true),
                Store::Unspecified if explicit_desktop => (None, true),
                Store::Unspecified => (version, false),
            };
            if let Some(selected) = selected {
                result.push_str("Exec=flamewm-browser-guard ");
                result.push_str(selected);
                if preserve_desktop {
                    result.push_str(" --preserve-desktop");
                }
                result.push_str(" -- ");
                result.push_str(exec);
            } else {
                result.push_str(line);
            }
        } else {
            result.push_str(line);
        }
        result.push('\n');
    }
    result
}

/// Remove stale Pass 28-30 entries only within our dedicated XDG overlay.
/// Existing user/system Brave launchers and unrelated overlay files are never touched.
fn remove_owned_brave_override(path: &Path) -> Result<(), String> {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && !metadata.file_type().is_file()
    {
        return Err("Brave overlay is not a regular file; preserving it".to_owned());
    }
    // Bounded read. An oversized or non-UTF-8 file is not ours: preserve it, do not remove it.
    let content = match flamewm_api::safe_config::read_text(path) {
        Ok(content) => content,
        Err(flamewm_api::safe_config::ReadFailure::NotFound) => return Ok(()),
        Err(failure) => {
            return Err(flamewm_api::safe_config::failure_reason(failure).to_owned());
        }
    };
    let legacy = content
        .lines()
        .any(|line| line.starts_with("Exec=env XDG_CURRENT_DESKTOP=KDE "));
    if content.starts_with(BRAVE_OVERLAY_MARKER) || legacy {
        fs::remove_file(path).map_err(|error| error.to_string())?;
    } else {
        return Err("Brave overlay is not generated by FlameWM; preserving it".to_owned());
    }
    Ok(())
}

fn install_applications_menu(config_dir: &Path) -> Result<(), String> {
    atomic_owned_file(
        &config_dir.join("menus/flamewm-applications.menu"),
        include_str!("../../../packaging/menus/flamewm-applications.menu"),
    )
}

/// Configure the session's `XDG_DATA_DIRS` / `XDG_CONFIG_DIRS` overlays. The
/// overlay is below the user's `XDG_CONFIG_HOME/XDG_DATA_HOME` but above system
/// defaults: user-chosen associations and desktop overrides always win.
/// Degraded compatibility is nonfatal; Plasma files and wallets are untouched.
pub fn configure(
    home: &Path,
    processes: &mut [flamewm_session_core::ProcessPlan],
) -> Result<(), String> {
    let first = processes.first().ok_or("missing FlameWM process plan")?;
    let config_home = first
        .environment
        .get("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| home.join(".config"));
    let data_home = first
        .environment
        .get("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| home.join(".local/share"));
    let existing_data_dirs = first
        .environment
        .get("XDG_DATA_DIRS")
        .cloned()
        .or_else(|| {
            std::env::var("XDG_DATA_DIRS")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let data_dirs = std::iter::once(data_home.clone())
        .chain(std::env::split_paths(&existing_data_dirs))
        .collect::<Vec<_>>();
    let existing_config_dirs = first
        .environment
        .get("XDG_CONFIG_DIRS")
        .cloned()
        .or_else(|| {
            std::env::var("XDG_CONFIG_DIRS")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| "/etc/xdg".into());
    let config_dirs = std::env::split_paths(&existing_config_dirs).collect::<Vec<_>>();
    let owned = config_home.join("flamewm/session-compat");
    let config_dir = owned.join("config");
    let data_dir = owned.join("data");
    // A source-checkout FlameWM has no /etc/xdg installation. Publish the
    // same standards-compliant menu into the session-owned config search root
    // before any WM or KDE application starts. Never modify user menus.
    install_applications_menu(&config_dir)?;
    // Autostart and activated applications need both overlay directories even
    // when no optional Brave desktop override is generated.
    fs::create_dir_all(&data_dir).map_err(|error| error.to_string())?;

    let kde = kde_mime_defaults(&config_home, &data_home, &config_dirs, &data_dirs);
    atomic_owned_file(
        &config_dir.join("flamewm-mimeapps.list"),
        &mime_defaults(kde, &data_dirs),
    )?;
    let associations = kde_mime_associations(&config_home, &data_home, &config_dirs, &data_dirs);
    let removed = user_removed_associations(&config_home, &config_dirs, &data_home, &data_dirs);
    atomic_owned_file(
        &config_dir.join("mimeapps.list"),
        &mime_associations(associations, &data_dirs, &removed),
    )?;

    // Regenerate only from original XDG sources, never our own previous copy.
    // Brave selects its wallet using the scoped Plasma environment.
    // Existing browser flags remain authoritative.
    let explicit_store = first
        .environment
        .get("FLAMEWM_BRAVE_PASSWORD_STORE")
        .map(String::as_str)
        .and_then(|value| match value {
            "kwallet5" => Some("5"),
            "kwallet6" => Some("6"),
            "basic" | "none" | "gnome-libsecret" => Some(value),
            _ => None,
        });
    let wallet = explicit_store
        .or_else(|| flamewm_session_core::resolve_browser_kwallet_version(&first.environment))
        .unwrap_or("brave-native");
    for id in CHROMIUM_DESKTOP_IDS {
        let brave = flamewm_session_core::is_brave_desktop_id(id);
        let destination = data_dir.join("applications").join(id);
        if let Err(error) = remove_owned_brave_override(&destination) {
            eprintln!("flamewm-session: {id} overlay kept; FlameWM overlay skipped: {error}");
            continue;
        }
        if let Some(contents) = data_dirs
            .iter()
            .filter(|dir| *dir != &data_dir)
            .map(|dir| dir.join("applications").join(id))
            .find_map(|path| flamewm_api::safe_config::read_text(&path).ok())
            && contents.contains("[Desktop Entry]")
        {
            // Explicit stores and automatic selection both preserve desktop
            // entries' own password-store flags.
            let version = brave.then_some(wallet);
            let generated = browser_desktop_entry(&contents, version);
            if generated.contains("Exec=flamewm-browser-guard ")
                && let Err(error) = atomic_owned_file(&destination, &generated)
            {
                eprintln!("flamewm-session: browser overlay {id} unavailable: {error}");
            }
        }
    }
    for plan in processes {
        let config = plan
            .environment
            .get("XDG_CONFIG_DIRS")
            .cloned()
            .unwrap_or_else(|| existing_config_dirs.clone());
        plan.environment.insert(
            "XDG_CONFIG_DIRS".into(),
            format!("{}:{config}", config_dir.display()),
        );
        let data = plan
            .environment
            .get("XDG_DATA_DIRS")
            .cloned()
            .unwrap_or_else(|| existing_data_dirs.clone());
        plan.environment.insert(
            "XDG_DATA_DIRS".into(),
            format!("{}:{data}", data_dir.display()),
        );
    }
    Ok(())
}

/// KDE's PAM authentication module holds the login credential; this helper
/// only completes an already-pending, PAM-owned Unix-socket handshake.
/// Never start a new wallet daemon or attempt a password prompt.
fn pam_socket_ready(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket())
}

/// KDE's `pam_kwallet_init` reads only `PAM_KWALLET5_LOGIN`; `PAM_KWALLET_LOGIN` names the same
/// handoff. The versioned name wins while it is a live socket, otherwise the generic one is used.
fn pam_kwallet_socket<'a>(
    versioned: Option<&'a OsStr>,
    generic: Option<&'a OsStr>,
) -> Option<&'a OsStr> {
    [versioned, generic]
        .into_iter()
        .flatten()
        .find(|path| pam_socket_ready(Path::new(path)))
}

pub fn finalize_pam_kwallet_login(environment: &BTreeMap<String, String>) -> bool {
    static PAM_INIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let versioned = std::env::var_os("PAM_KWALLET5_LOGIN").filter(|value| !value.is_empty());
    let generic = std::env::var_os("PAM_KWALLET_LOGIN").filter(|value| !value.is_empty());
    let Some(socket) = pam_kwallet_socket(versioned.as_deref(), generic.as_deref()) else {
        if versioned.is_some() || generic.is_some() {
            eprintln!(
                "flamewm-session: PAM KWallet handoff socket unavailable; automatic unlock unverified"
            );
            return false;
        }
        // Passwordless login, missing PAM hook, or a session where PAM already
        // completed its handshake: no credential is available to synthesize.
        if environment.contains_key("KDE_SESSION_VERSION") {
            eprintln!(
                "flamewm-session: no PAM KWallet handoff supplied; wallet unlock status unverified"
            );
        }
        return true;
    };
    *PAM_INIT.get_or_init(|| {
        let helper = [
            "/usr/lib/x86_64-linux-gnu/libexec/pam_kwallet_init",
            "/usr/lib/pam_kwallet_init", "/usr/libexec/pam_kwallet_init",
            "/usr/lib/x86_64-linux-gnu/pam_kwallet_init",
        ]
        .into_iter()
        .find(|path| installed(Path::new(path)));
        let Some(path) = helper else {
            eprintln!("flamewm-session: pam_kwallet_init missing; automatic unlock unavailable");
            return false;
        };
        let Ok(mut child) = Command::new(path)
            .envs(environment)
            .env("PAM_KWALLET5_LOGIN", socket)
            .spawn()
        else {
            eprintln!("flamewm-session: unable to run PAM KWallet handoff helper");
            return false;
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return true,
                Ok(Some(_)) => {
                    eprintln!("flamewm-session: PAM KWallet handoff failed; wallet may require manual unlock");
                    return false;
                }
                Err(_) => {
                    flamewm_wm_x11::startup_safety::reap_after_kill(
                        &mut child,
                        flamewm_wm_x11::startup_safety::KILL_REAP_LIMIT,
                    );
                    eprintln!("flamewm-session: PAM KWallet handoff failed; wallet may require manual unlock");
                    return false;
                }
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
                Ok(None) => {
                    flamewm_wm_x11::startup_safety::reap_after_kill(
                        &mut child,
                        flamewm_wm_x11::startup_safety::KILL_REAP_LIMIT,
                    );
                    eprintln!("flamewm-session: PAM KWallet handoff timed out; wallet may require manual unlock");
                    return false;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pam_kwallet_socket_prefers_live_versioned_then_generic() {
        use std::os::unix::net::UnixListener;
        let root = std::env::temp_dir().join(format!("flamewm-pam-kwallet-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("root");
        let versioned = root.join("kwallet5.socket");
        let generic = root.join("kwallet.socket");
        let stale = root.join("stale");
        let missing = root.join("missing.socket");
        std::fs::write(&stale, "").expect("stale regular file");
        let _live_versioned = UnixListener::bind(&versioned).expect("bind versioned");
        let _live_generic = UnixListener::bind(&generic).expect("bind generic");
        let (v, g) = (versioned.as_os_str(), generic.as_os_str());
        assert_eq!(pam_kwallet_socket(Some(v), Some(g)), Some(v));
        assert_eq!(pam_kwallet_socket(None, Some(g)), Some(g));
        assert_eq!(pam_kwallet_socket(Some(stale.as_os_str()), Some(g)), Some(g));
        assert_eq!(pam_kwallet_socket(Some(missing.as_os_str()), Some(g)), Some(g));
        assert_eq!(pam_kwallet_socket(Some(missing.as_os_str()), None), None);
        assert_eq!(pam_kwallet_socket(None, None), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn brave_desktop_entry(original: &str, version: &str) -> String {
        browser_desktop_entry(original, Some(version))
    }

    #[test]
    fn non_brave_entries_only_guard_explicit_wallet_choices() {
        let desktop = "[Desktop Entry]\n\
            Exec=chromium %U\n\
            [Desktop Action private]\n\
            Exec=chromium --incognito\n";
        let generated = browser_desktop_entry(desktop, None);
        assert!(!generated.contains("flamewm-browser-guard"));
        assert!(generated.contains("Exec=chromium %U"));
        assert!(generated.contains("Exec=chromium --incognito"));

        let desktop = "Exec=chromium --password-store=kwallet6 %U\n\
            Exec=chromium --password-store=basic %U\n\
            Exec=chromium %U\n";
        let generated = browser_desktop_entry(desktop, None);
        assert!(generated.contains(
            "Exec=flamewm-browser-guard 6 --preserve-desktop -- chromium --password-store=kwallet6 %U"
        ));
        assert!(generated.contains("Exec=chromium --password-store=basic %U"));
        assert!(generated.contains("Exec=chromium %U"));
    }

    #[test]
    fn atomic_owned_file_skips_identical_bytes_and_rewrites_changed_ones() {
        use std::os::unix::fs::MetadataExt;
        let root = std::env::temp_dir().join(format!("flamewm-owned-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("menus/flamewm-applications.menu");
        atomic_owned_file(&path, "first\n").expect("first write");
        // A correct 0600 identical file is skipped: same inode and mtime before and after.
        let before = std::fs::metadata(&path).expect("metadata");
        atomic_owned_file(&path, "first\n").expect("identical bytes, owned mode");
        let after = std::fs::metadata(&path).expect("metadata");
        assert_eq!(before.ino(), after.ino());
        assert_eq!(
            before.modified().expect("mtime"),
            after.modified().expect("mtime")
        );
        // Identical bytes under a wrong mode must repair to 0600, not be skipped.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).expect("mark file");
        atomic_owned_file(&path, "first\n").expect("identical bytes, wrong mode");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        // A same-prefix file of the wrong length is rewritten, not matched by prefix.
        std::fs::write(&path, "first\nextra\n").expect("grow file");
        atomic_owned_file(&path, "first\n").expect("wrong length");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "first\n");
        atomic_owned_file(&path, "second\n").expect("changed bytes");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "second\n");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn kde_associations_preserved_and_common_defaults_only_fill_missing_types() {
        let kde = "[Added Associations]\ntext/plain=bad.desktop;org.kde.kate.desktop;\n[Removed Associations]\ntext/plain=user-hidden.desktop;\n[Default Applications]\ntext/plain=org.kde.kate.desktop;\nvideo/mp4=org.kde.haruna.desktop;\n";
        assert_eq!(
            defaults_from_kde(kde).get("text/plain").map(String::as_str),
            Some("org.kde.kate.desktop;")
        );
        assert_eq!(
            associations_from_kde(kde)
                .get(&("[Removed Associations]".to_owned(), "text/plain".to_owned()))
                .unwrap(),
            &["user-hidden.desktop"]
        );
        let text = mime_defaults(defaults_from_kde(kde), &[]);
        assert!(!text.contains("text/plain="));
        assert!(!text.contains("video/mp4="));
    }
    #[test]
    fn generated_generic_associations_add_installed_handlers_and_keep_removals() {
        let root =
            std::env::temp_dir().join(format!("flamewm-associations-{}", std::process::id()));
        let apps = root.join("applications");
        std::fs::create_dir_all(&apps).expect("create fixture application directory");
        std::fs::write(
            apps.join("kate.desktop"),
            "[Desktop Entry]\nType=Application\nName=Kate\nExec=kate %U\n",
        )
        .unwrap();
        let associations = associations_from_kde(
            "[Added Associations]\ntext/plain=stale.desktop;kate.desktop;\n[Removed Associations]\ntext/plain=user-hidden.desktop;\n",
        );
        let generated = mime_associations(
            associations.clone(),
            std::slice::from_ref(&root),
            &BTreeMap::new(),
        );
        assert!(generated.contains("[Added Associations]\ntext/plain=kate.desktop;\n"));
        assert!(generated.contains("[Removed Associations]\ntext/plain=user-hidden.desktop;\n"));
        assert!(!generated.contains("stale.desktop"));
        let protected =
            BTreeMap::from([("text/plain".to_owned(), vec!["kate.desktop".to_owned()])]);
        let generated = mime_associations(associations, std::slice::from_ref(&root), &protected);
        assert!(!generated.contains("text/plain=kate.desktop;"));
        assert!(generated.contains("[Removed Associations]\ntext/plain=user-hidden.desktop;\n"));
        assert!(!generated.contains("stale.desktop"));
        std::fs::remove_dir_all(&root).expect("remove fixture");
    }
    #[test]
    fn missing_kde_video_player_falls_back_to_an_installed_handler() {
        let root = std::env::temp_dir().join(format!("flamewm-mime-{}", std::process::id()));
        let apps = root.join("applications");
        std::fs::create_dir_all(&apps).expect("create fixture application directory");
        std::fs::write(
            apps.join("vlc.desktop"),
            "[Desktop Entry]\nType=Application\nName=VLC\nExec=vlc %U\nMimeType=video/mp4;\n",
        )
        .expect("create fixture desktop file");
        let dirs = [root.clone()];
        let preferred = BTreeMap::from([(
            "video/mp4".to_owned(),
            "org.kde.haruna.desktop;vlc.desktop;".to_owned(),
        )]);
        let generated = mime_defaults(preferred, &dirs);
        assert!(generated.contains("video/mp4=vlc.desktop;"));
        assert!(!generated.contains("video/mp4=org.kde.haruna.desktop;"));
        std::fs::remove_dir_all(&root).expect("remove fixture");
    }

    #[test]
    fn brave_desktop_override_keeps_actions_and_existing_flags() {
        let desktop = "[Desktop Entry]\nExec=/usr/bin/brave-browser %U\n[Desktop Action new-private-window]\nExec=/usr/bin/brave-browser --incognito\n";
        let changed = brave_desktop_entry(desktop, "6");
        assert!(changed.contains("Exec=flamewm-browser-guard 6 -- /usr/bin/brave-browser %U"));
        assert!(
            changed.contains("Exec=flamewm-browser-guard 6 -- /usr/bin/brave-browser --incognito")
        );
        let explicit = brave_desktop_entry(
            "Exec=brave --password-store=kwallet5 --user-data-dir=/profile %U\n",
            "6",
        );
        assert!(explicit.contains("Exec=flamewm-browser-guard 5 --preserve-desktop -- brave --password-store=kwallet5 --user-data-dir=/profile %U"));
        let separate = brave_desktop_entry("Exec=brave --password-store kwallet5 %U\n", "6");
        assert!(separate.contains(
            "Exec=flamewm-browser-guard unknown --preserve-desktop -- brave --password-store kwallet5 %U"
        ));
        let libsecret =
            brave_desktop_entry("Exec=brave --password-store=gnome-libsecret %U\n", "6");
        assert!(libsecret.contains("Exec=brave --password-store=gnome-libsecret %U"));
        let generic = brave_desktop_entry("Exec=brave --password-store=kwallet %U\n", "6");
        assert!(
            generic
                .contains("Exec=flamewm-browser-guard unknown --preserve-desktop -- brave --password-store=kwallet %U")
        );
        let explicit_desktop = brave_desktop_entry(
            "Exec=env XDG_CURRENT_DESKTOP=KDE brave --password-store=kwallet %U\n",
            "6",
        );
        assert!(explicit_desktop.contains(
            "Exec=flamewm-browser-guard unknown --preserve-desktop -- env XDG_CURRENT_DESKTOP=KDE brave --password-store=kwallet %U"
        ));
        let duplicate = brave_desktop_entry(
            "Exec=brave --password-store=kwallet5 --password-store=kwallet6 %U\n",
            "6",
        );
        assert!(duplicate.contains("Exec=flamewm-browser-guard unknown --preserve-desktop -- brave --password-store=kwallet5 --password-store=kwallet6 %U"));
        let quoted = brave_desktop_entry("Exec=brave --password-store=\"kwallet5\" %U\n", "6");
        assert!(quoted.contains("Exec=flamewm-browser-guard 5 --preserve-desktop -- brave --password-store=\"kwallet5\" %U"));
        let user_desktop =
            brave_desktop_entry("Exec=env XDG_CURRENT_DESKTOP=GNOME brave %U\n", "6");
        assert!(user_desktop.contains("Exec=env XDG_CURRENT_DESKTOP=GNOME brave %U"));
        let wrapped = brave_desktop_entry(
            "[Desktop Entry]\nExec=\"/opt/browser wrapper\" --user-data-dir=/profile %U\n[Desktop Action private]\nExec=\"/opt/browser wrapper\" --incognito %U\n",
            "5",
        );
        assert!(wrapped.contains(
            "Exec=flamewm-browser-guard 5 -- \"/opt/browser wrapper\" --user-data-dir=/profile %U"
        ));
        assert!(
            wrapped.contains(
                "Exec=flamewm-browser-guard 5 -- \"/opt/browser wrapper\" --incognito %U"
            )
        );
        assert!(
            brave_desktop_entry("Exec=brave %U\n", "brave-native")
                .contains("Exec=flamewm-browser-guard brave-native -- brave %U")
        );
        assert!(
            brave_desktop_entry("Exec=brave %U\n", "auto")
                .contains("Exec=flamewm-browser-guard auto -- brave %U")
        );
        assert!(
            brave_desktop_entry("Exec=brave %U\n", "unknown")
                .contains("Exec=flamewm-browser-guard unknown -- brave %U")
        );
        assert!(
            !brave_desktop_entry("Exec=env KDE_SESSION_VERSION=5 brave %U\n", "6")
                .contains("flamewm-browser-guard")
        );
    }

    #[test]
    fn chromium_overlay_ids_are_unique_desktop_files_including_chromium() {
        let mut ids = CHROMIUM_DESKTOP_IDS.to_vec();
        assert!(ids.contains(&"chromium.desktop"));
        assert!(ids.iter().all(|id| id.ends_with(".desktop")));
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), CHROMIUM_DESKTOP_IDS.len());
    }

    #[test]
    fn missing_pam_socket_does_not_initiate_wallet_handshake() {
        let path = std::env::temp_dir().join(format!("flamewm-missing-pam-{}", std::process::id()));
        assert!(!pam_socket_ready(&path));
        let root = std::env::temp_dir().join(format!("flamewm-pam-socket-{}", std::process::id()));
        let _ = fs::remove_file(&root);
        let listener = std::os::unix::net::UnixListener::bind(&root).expect("disposable socket");
        assert!(pam_socket_ready(&root));
        drop(listener);
        fs::remove_file(&root).expect("remove disposable socket");
    }

    #[test]
    fn only_generated_brave_entries_are_removed() {
        let root = std::env::temp_dir().join(format!("flamewm-owned-brave-{}", std::process::id()));
        let _ = fs::remove_file(&root);
        fs::write(
            &root,
            "[Desktop Entry]\nExec=brave --profile-directory=Default\n",
        )
        .expect("write fixture");
        assert!(remove_owned_brave_override(&root).is_err());
        assert!(root.exists());
        fs::write(
            &root,
            brave_desktop_entry("[Desktop Entry]\nExec=brave %U\n", "5"),
        )
        .expect("write generated fixture");
        remove_owned_brave_override(&root).expect("remove generated file");
        assert!(!root.exists());
        fs::write(
            &root,
            "[Desktop Entry]\nExec=env XDG_CURRENT_DESKTOP=KDE brave %U\n",
        )
        .expect("legacy fixture");
        remove_owned_brave_override(&root).expect("remove legacy file");
        assert!(!root.exists());
    }

    #[test]
    fn oversized_kde_mime_file_is_not_parsed() {
        let root =
            std::env::temp_dir().join(format!("flamewm-mime-oversized-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create fixture directory");
        let content = format!(
            "[Default Applications]\ntext/plain=kate.desktop;\n{}\n",
            "#".repeat(flamewm_api::safe_config::MAX_CONFIG_BYTES as usize)
        );
        fs::write(root.join("kde-mimeapps.list"), content).expect("write oversized fixture");
        assert!(kde_mime_defaults(&root, &root, &[], &[]).is_empty());
        fs::remove_dir_all(&root).expect("remove fixture");
    }

    #[test]
    fn brave_overlay_guards_only_unresolved_or_explicit_kwallet_exec_lines() {
        let overlay = brave_desktop_entry(
            "Exec=env XDG_CURRENT_DESKTOP=KDE brave --password-store=kwallet5 %U\n\
             Exec=brave --password-store=none %U\n\
             Exec=sh -c \"brave --password-store=kwallet5\"\n\
             Exec=brave %U\n",
            "6",
        );
        assert!(overlay.contains(
            "Exec=flamewm-browser-guard 5 --preserve-desktop -- env XDG_CURRENT_DESKTOP=KDE brave --password-store=kwallet5 %U\n"
        ));
        assert!(overlay.contains("Exec=brave --password-store=none %U\n"));
        assert!(overlay.contains(
            "Exec=flamewm-browser-guard unknown --preserve-desktop -- sh -c \"brave --password-store=kwallet5\"\n"
        ));
        assert!(overlay.contains("Exec=flamewm-browser-guard 6 -- brave %U\n"));
    }
}
