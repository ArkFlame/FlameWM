//! FlameWM session launch and supervision policy.
//!
//! This crate is intentionally independent. It plans FlameWM-owned processes only; process
//! spawning, signals, and parent-death handling remain adapter responsibilities.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use flamewm_api::settings::AppearanceMode;

pub mod appearance;
mod browser_switch;
pub mod component_reload;
pub mod diagnostics;
pub mod display_layout;
pub mod display_order;
mod exec_line;
pub use appearance::{
    AppearancePlan, AppearanceProbe, Toolkit, ToolkitStatus, gtk3_theme_name,
    kde_platform_theme_installed, materialize_owned_files, owned_appearance_root, plan_appearance,
    resolve_startup_appearance,
};
pub use browser_switch::{BrowserPasswordStore, browser_password_store, explicit_desktop_identity};
pub use exec_line::{tokenize_exec, unescape_string_value};

/// Default cursor: the bundled Breeze theme (LGPL-3.0, `assets/cursors`).
/// Also the final fallback, and the id used for explicit saved selections from earlier builds.
pub const CURSOR_THEME_ID: &str = "FlameWM-Breeze-Dark";
/// The 15 names every complete cursor theme provides, raw or through [`CURSOR_ALIASES`].
pub const STANDARD_CURSOR_NAMES: [&str; 15] = [
    "default",
    "pointer",
    "text",
    "wait",
    "progress",
    "grab",
    "grabbing",
    "move",
    "ew-resize",
    "ns-resize",
    "nesw-resize",
    "nwse-resize",
    "crosshair",
    "not-allowed",
    "help",
];

/// `Xcursor` alias target for each standard name, used when no raw file exists.
pub const CURSOR_ALIASES: [(&str, &str); 15] = [
    ("default", "left_ptr"),
    ("pointer", "hand2"),
    ("text", "xterm"),
    ("wait", "watch"),
    ("progress", "left_ptr_watch"),
    ("grab", "openhand"),
    ("grabbing", "closedhand"),
    ("move", "fleur"),
    ("ew-resize", "sb_h_double_arrow"),
    ("ns-resize", "sb_v_double_arrow"),
    ("nesw-resize", "bottom_left_corner"),
    ("nwse-resize", "bottom_right_corner"),
    ("crosshair", "cross"),
    ("not-allowed", "crossed_circle"),
    ("help", "question_arrow"),
];

/// True when `name` is a raw file in `theme` (its `cursors/` dir) or its alias target is.
#[must_use]
pub fn cursor_covers(theme: &Path, name: &str) -> bool {
    let cursors = theme.join("cursors");
    if cursors.join(name).is_file() {
        return true;
    }
    CURSOR_ALIASES
        .iter()
        .find(|(standard, _)| *standard == name)
        .is_some_and(|(_, target)| cursors.join(target).is_file())
}

/// Installed Breeze cursor family, used when the bundled theme is absent.
pub const BREEZE_CURSOR_THEME_ID: &str = "breeze_cursors";
/// Adwaita (LGPL-3.0 or CC-BY-SA), the second fallback after Breeze.
pub const ADWAITA_CURSOR_THEME_ID: &str = "Adwaita";
/// Detect-only (GPL-3.0 upstream, never bundled). Selected only when the user names it.
pub const MACTAHOE_CURSOR_THEME_ID: &str = "MacTahoe-dark-cursors";
pub const CURSOR_SIZE: &str = "24";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorThemeFamily {
    MacTahoe,
    Oxygen,
}

/// A catalog and fallback policy based on stable directory ids, never a theme
/// display name. Dashes/underscores delimit real upstream cursor variants.
#[must_use]
pub fn cursor_theme_family(id: &str) -> Option<CursorThemeFamily> {
    let id = id.to_ascii_lowercase();
    let variant = |prefix: &str| {
        id == prefix
            || id
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('-') || rest.starts_with('_'))
    };
    if variant("mactahoe") {
        Some(CursorThemeFamily::MacTahoe)
    } else if variant("oxygen") || variant("oxy") {
        Some(CursorThemeFamily::Oxygen)
    } else {
        None
    }
}

/// Resolve the cursor used by the WM and XSETTINGS. Explicit installed ids
/// (including detect-only third-party choices) win. Otherwise the Breeze
/// family: bundled Breeze, then installed `breeze_cursors`, then Adwaita,
/// then the bundled id. Never auto-selects detect-only themes and never
/// creates, deletes, or mutates host cursor directories.
#[must_use]
pub fn resolve_cursor_theme(requested: &str, search_path: &str) -> String {
    let roots: Vec<&str> = search_path
        .split(':')
        .filter(|root| !root.is_empty())
        .collect();
    let installed = |name: &str| {
        !name.is_empty()
            && !name.contains(['/', '\\'])
            && !matches!(name, "." | "..")
            && roots
                .iter()
                .any(|root| Path::new(root).join(name).join("cursors").is_dir())
    };
    let requested = requested.trim();
    if installed(requested) {
        return requested.to_owned();
    }
    let has_pointer = |name: &str| {
        roots.iter().any(|root| {
            Path::new(root)
                .join(name)
                .join("cursors/left_ptr")
                .is_file()
        })
    };
    [
        CURSOR_THEME_ID,
        BREEZE_CURSOR_THEME_ID,
        ADWAITA_CURSOR_THEME_ID,
    ]
    .into_iter()
    .find(|id| has_pointer(id))
    .unwrap_or(CURSOR_THEME_ID)
    .to_owned()
}

/// Resolves a request and returns it only when the applied theme would change. A steady request
/// (the trimmed request equals the applied theme and resolves to itself) reuses its last
/// resolution for `PROBE_REVALIDATION_INTERVAL`, so repeated settings-visual syncs do not stat
/// `XCURSOR_PATH`. A fallback is never cached, so its reload keeps retrying; revalidation is
/// bounded, so an uninstalled confirmed theme is eventually noticed and falls back. The entry
/// lives in [`SessionProbeCache`], so [`invalidate_session_probes`] also drops it on reconnect.
#[must_use]
pub fn cursor_theme_reload(
    applied: Option<&str>,
    requested: &str,
    search_path: &str,
) -> Option<String> {
    cursor_theme_reload_cached(
        session_probe_cache(),
        applied,
        requested,
        search_path,
        Instant::now(),
    )
}

pub(crate) fn lock_or_recover<T>(cache: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A poisoned cache holds no invariant worth failing a sync/probe over.
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How long an environment/file probe result may be reused before it is
/// rechecked. Bounded so a daemon or plugin installed after the first probe is
/// noticed without statting/reading the same paths on every call within one
/// session start.
const PROBE_REVALIDATION_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) struct ProbeEntry<K, V> {
    key: K,
    value: V,
    checked_at: Instant,
}

pub(crate) fn probe_fresh<'a, K: PartialEq, V>(
    entry: &'a Option<ProbeEntry<K, V>>,
    key: &K,
    now: Instant,
) -> Option<&'a V> {
    entry
        .as_ref()
        .filter(|entry| {
            entry.key == *key
                && now.saturating_duration_since(entry.checked_at) < PROBE_REVALIDATION_INTERVAL
        })
        .map(|entry| &entry.value)
}

pub(crate) fn note_probe<K, V>(
    slot: &mut Option<ProbeEntry<K, V>>,
    key: K,
    value: V,
    checked_at: Instant,
) {
    *slot = Some(ProbeEntry {
        key,
        value,
        checked_at,
    });
}

/// Bounded probe results shared by the session-start path. One entry per probe
/// bounds memory; a changed key (e.g. `PATH`, `QT_PLUGIN_PATH`) or expiry
/// simply reprobes. No threads, timers or listeners are created, so there is
/// nothing to leak: [`invalidate_session_probes`] drops every entry.
#[derive(Debug, Default)]
pub(crate) struct SessionProbeCache {
    pub(crate) kwallet: Option<ProbeEntry<(), (bool, bool)>>,
    pub(crate) gnome_keyring: Option<ProbeEntry<Option<std::ffi::OsString>, bool>>,
    pub(crate) kde_plugin: Option<ProbeEntry<String, bool>>,
    pub(crate) breeze_scheme: Option<ProbeEntry<std::path::PathBuf, Option<String>>>,
    pub(crate) gtk3_theme: Option<ProbeEntry<appearance::Gtk3ThemeKey, Option<&'static str>>>,
    /// Steady cursor request `(requested, search path)` already confirmed installed. A fallback
    /// is never stored, so an uninstalled request keeps retrying.
    pub(crate) cursor_theme: Option<ProbeEntry<(String, String), ()>>,
}

pub(crate) fn session_probe_cache() -> &'static Mutex<SessionProbeCache> {
    static CACHE: OnceLock<Mutex<SessionProbeCache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

// Kept so the cursor-cache unit tests can exercise the shared probe cache without edits.
#[cfg(test)]
type CursorThemeCache = SessionProbeCache;
#[cfg(test)]
const CURSOR_REVALIDATION_INTERVAL: Duration = PROBE_REVALIDATION_INTERVAL;

/// Retire every cached probe result. Call on logout/lock/resume owner
/// lifecycle transitions so a resumed or new owner reprobes instead of
/// reusing a pre-transition backend/plugin decision; a fresh probe is then
/// taken (fail-open: a miss resolves to the same value an uncached probe
/// would return, never to a fabricated one).
///
/// The whole cache is reset rather than field by field: every probe slot has
/// exactly one invalidation owner, so a newly added slot cannot be left stale
/// after a transition.
pub fn invalidate_session_probes() {
    *lock_or_recover(session_probe_cache()) = SessionProbeCache::default();
}

/// Resolve only when the request differs from the applied theme. A confirmed steady request
/// (the request resolved to itself) inside the revalidation window returns the cached no-change
/// decision without any filesystem stats. An uninstalled steady request resolves to a fallback
/// and is never cached, so callers keep retrying the fallback on every sync.
fn cursor_theme_reload_cached(
    cache: &Mutex<SessionProbeCache>,
    applied: Option<&str>,
    requested: &str,
    search_path: &str,
    now: Instant,
) -> Option<String> {
    let requested = requested.trim();
    let steady = applied == Some(requested);
    let key = || (requested.to_owned(), search_path.to_owned());
    if steady && probe_fresh(&lock_or_recover(cache).cursor_theme, &key(), now).is_some() {
        return None;
    }
    let resolved = resolve_cursor_theme(requested, search_path);
    // Only a request that resolved to itself is confirmed installed. A fallback is a pending
    // reload: caching it would cancel the retry that callers perform on the next settings sync.
    if steady && resolved == requested {
        note_probe(&mut lock_or_recover(cache).cursor_theme, key(), (), now);
    }
    (applied != Some(resolved.as_str())).then_some(resolved)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPaths {
    pub bindir: PathBuf,
    pub config_home: PathBuf,
    pub data_root: PathBuf,
}

impl SessionPaths {
    #[must_use]
    pub fn flamewm_binary(&self) -> PathBuf {
        self.bindir.join("flamewm")
    }

    #[must_use]
    pub fn shell_binary(&self) -> PathBuf {
        self.bindir.join("flamewm-shell")
    }

    #[must_use]
    pub fn desktop_binary(&self) -> PathBuf {
        self.bindir.join("flamewm-desktop")
    }

    #[must_use]
    pub fn config_dir(&self) -> PathBuf {
        self.config_home.join("flamewm")
    }

    #[must_use]
    pub fn cursor_search_root(&self) -> PathBuf {
        self.data_root.join("icons")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRole {
    WindowManager,
    Desktop,
    Shell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessPlan {
    pub role: SessionRole,
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub environment: BTreeMap<String, String>,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLaunchPlan {
    pub processes: Vec<ProcessPlan>,
}

#[must_use]
pub fn build_launch_plan(
    paths: &SessionPaths,
    wm_passthrough: &[String],
    existing_env: &BTreeMap<String, String>,
) -> SessionLaunchPlan {
    build_launch_plan_with_cursor_library_path(paths, wm_passthrough, existing_env, None)
}

#[must_use]
pub fn build_launch_plan_with_appearance(
    paths: &SessionPaths,
    wm_passthrough: &[String],
    existing_env: &BTreeMap<String, String>,
    cursor_library_path: Option<&str>,
    appearance: AppearanceMode,
) -> SessionLaunchPlan {
    let mut plan = build_launch_plan_with_cursor_library_path(
        paths,
        wm_passthrough,
        existing_env,
        cursor_library_path,
    );
    let probe = AppearanceProbe {
        kde_platform_theme: kde_platform_theme_installed(existing_env),
        ..AppearanceProbe::default()
    };
    let overlay = plan_appearance(paths, existing_env, appearance, probe).environment;
    for process in &mut plan.processes {
        for (key, value) in &overlay {
            process.environment.insert(key.clone(), value.clone());
        }
    }
    plan
}

#[must_use]
pub fn build_launch_plan_with_cursor_library_path(
    paths: &SessionPaths,
    wm_passthrough: &[String],
    existing_env: &BTreeMap<String, String>,
    cursor_library_path: Option<&str>,
) -> SessionLaunchPlan {
    let environment = flame_environment(paths, existing_env, cursor_library_path);
    let wm_arguments = wm_passthrough
        .iter()
        .filter(|argument| !argument.starts_with("--config-dir="))
        .cloned()
        .collect::<Vec<_>>();

    SessionLaunchPlan {
        processes: vec![
            ProcessPlan {
                role: SessionRole::WindowManager,
                program: paths.flamewm_binary(),
                arguments: wm_arguments,
                environment: environment.clone(),
                required: true,
            },
            ProcessPlan {
                role: SessionRole::Desktop,
                program: paths.desktop_binary(),
                arguments: Vec::new(),
                environment: environment.clone(),
                required: true,
            },
            ProcessPlan {
                role: SessionRole::Shell,
                program: paths.shell_binary(),
                arguments: Vec::new(),
                environment,
                required: true,
            },
        ],
    }
}

/// Desktop IDs whose Chromium-based browser launches may need the Plasma
/// wallet context. Keep catalog launches and session overlays in agreement.
pub const CHROMIUM_DESKTOP_IDS: &[&str] = &[
    "brave-browser.desktop",
    "brave-browser-stable.desktop",
    "com.brave.Browser.desktop",
    "chromium.desktop",
    "chromium-browser.desktop",
    "org.chromium.Chromium.desktop",
    "google-chrome.desktop",
    "google-chrome-stable.desktop",
    "com.google.Chrome.desktop",
    "vivaldi-stable.desktop",
    "microsoft-edge.desktop",
    "opera.desktop",
];

/// Only Brave profiles are covered by the legacy Brave-only override.
#[must_use]
pub fn is_brave_desktop_id(id: &str) -> bool {
    matches!(
        id,
        "brave-browser.desktop" | "brave-browser-stable.desktop" | "com.brave.Browser.desktop"
    )
}

/// Resolve an explicitly selected browser backend. Session identity and
/// installed daemons do not establish a profile's encryption key.
fn browser_store_override(environment: &BTreeMap<String, String>) -> Option<&str> {
    environment
        .get("FLAMEWM_BROWSER_PASSWORD_STORE")
        .or_else(|| environment.get("FLAMEWM_BRAVE_PASSWORD_STORE"))
        .map(String::as_str)
}

/// Resolve KWallet's generation only from an explicit selection.
#[must_use]
pub fn resolve_browser_kwallet_version(
    environment: &BTreeMap<String, String>,
) -> Option<&'static str> {
    match browser_store_override(environment) {
        Some("kwallet5") => Some("5"),
        Some("kwallet6") => Some("6"),
        _ => None,
    }
}

#[cfg(test)]
mod browser_provenance_tests {
    use super::*;

    #[test]
    fn brave_setting_applies_only_to_brave_desktop_ids() {
        for id in [
            "brave-browser.desktop",
            "brave-browser-stable.desktop",
            "com.brave.Browser.desktop",
        ] {
            assert!(is_brave_desktop_id(id));
        }
        assert!(!is_brave_desktop_id("chromium.desktop"));
        assert!(!is_brave_desktop_id("google-chrome.desktop"));
    }

    #[test]
    fn browser_wallet_requires_explicit_profile_selection() {
        let mut env = BTreeMap::from([
            ("XDG_CURRENT_DESKTOP".to_owned(), "FlameWM".to_owned()),
            ("KDE_SESSION_VERSION".to_owned(), "6".to_owned()),
        ]);
        assert_eq!(resolve_browser_kwallet_version(&env), None);
        env.insert("XDG_CURRENT_DESKTOP".to_owned(), "KDE".to_owned());
        assert_eq!(resolve_browser_kwallet_version(&env), None);
        env.insert(
            "FLAMEWM_BRAVE_PASSWORD_STORE".to_owned(),
            "kwallet5".to_owned(),
        );
        assert_eq!(resolve_browser_kwallet_version(&env), Some("5"));
        env.insert(
            "FLAMEWM_BRAVE_PASSWORD_STORE".to_owned(),
            "gnome-libsecret".to_owned(),
        );
        assert_eq!(resolve_browser_kwallet_version(&env), None);
    }
}

/// Select a KDE-generation hint without inspecting browser profiles or wallet secrets.
/// Explicit provenance wins. If both daemon generations exist, availability
/// alone is ambiguous and cannot determine the browser's previous backend.
#[must_use]
pub fn resolve_kwallet_version(
    existing_env: &BTreeMap<String, String>,
    installed5: bool,
    installed6: bool,
) -> Option<&'static str> {
    match browser_store_override(existing_env) {
        Some("kwallet5") => return Some("5"),
        Some("kwallet6") => return Some("6"),
        Some("gnome-libsecret" | "basic" | "none") => return None,
        _ => {}
    }
    // A leftover KDE_SESSION_VERSION from a different desktop is not
    // trustworthy. Treat it as provenance only when inherited with a real
    // KDE desktop identity (or via the explicit FlameWM override above).
    if existing_env
        .get("XDG_CURRENT_DESKTOP")
        .is_some_and(|desktop| desktop.split(':').any(|part| part == "KDE"))
    {
        match existing_env.get("KDE_SESSION_VERSION").map(String::as_str) {
            Some("5") => return Some("5"),
            Some("6") => return Some("6"),
            _ => {}
        }
    }
    match (installed5, installed6) {
        (true, false) => Some("5"),
        (false, true) => Some("6"),
        // Both generations can be present on a Plasma 6 system (the KWallet5 D-Bus
        // service is often an alias whose Exec is kwalletd6). Plasma 6's browser
        // backend is KWallet6; the explicit FLAMEWM_BRAVE_PASSWORD_STORE=kwallet5
        // override above still wins for an older profile.
        (true, true) => Some("6"),
        (false, false) => None,
    }
}

/// Whether the wallet generation is actually installed. A D-Bus service file is
/// not proof: KDE ships `org.kde.kwalletd5.service` with `Exec=/usr/bin/kwalletd6`
/// on Plasma 6. Only a service that launches that generation's daemon counts.
#[must_use]
pub fn installed_kwallet_generations() -> (bool, bool) {
    installed_kwallet_generations_at(session_probe_cache(), Instant::now())
}

fn installed_kwallet_generations_at(
    cache: &Mutex<SessionProbeCache>,
    now: Instant,
) -> (bool, bool) {
    if let Some(value) = probe_fresh(&lock_or_recover(cache).kwallet, &(), now) {
        return *value;
    }
    let value = installed_kwallet_generations_uncached();
    note_probe(&mut lock_or_recover(cache).kwallet, (), value, now);
    value
}

fn installed_kwallet_generations_uncached() -> (bool, bool) {
    let installed6 = Path::new("/usr/bin/kwalletd6").is_file()
        || Path::new("/usr/bin/ksecretd").is_file()
        || service_runs(
            "/usr/share/dbus-1/services/org.kde.kwalletd6.service",
            "kwalletd6",
        );
    let installed5 = Path::new("/usr/bin/kwalletd5").is_file()
        || service_runs(
            "/usr/share/dbus-1/services/org.kde.kwalletd5.service",
            "kwalletd5",
        );
    (installed5, installed6)
}

fn service_runs(service: &str, daemon: &str) -> bool {
    use std::io::Read as _;
    // Capped: a system service file is a few hundred bytes; a huge one is not read whole.
    const MAX_SERVICE_BYTES: u64 = 256 * 1024;
    let mut text = String::new();
    let read = std::fs::File::open(service)
        .and_then(|file| file.take(MAX_SERVICE_BYTES).read_to_string(&mut text));
    read.is_ok() && service_text_runs(&text, daemon)
}

/// True only when a D-Bus service file actually launches `daemon`. KDE ships
/// `org.kde.kwalletd5.service` with `Exec=/usr/bin/kwalletd6` on Plasma 6.
#[must_use]
pub fn service_text_runs(text: &str, daemon: &str) -> bool {
    text.lines().any(|line| {
        line.strip_prefix("Exec=").is_some_and(|exec| {
            exec.split_whitespace().any(|arg| {
                Path::new(arg).file_name().and_then(|name| name.to_str()) == Some(daemon)
            })
        })
    })
}

/// The secret store a FlameWM session shares with the browsers it launches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyring {
    KWallet(&'static str),
    GnomeKeyring,
    Absent,
}

/// Parse the environment emitted by `gnome-keyring-daemon --start` without
/// evaluating shell syntax or accepting assignments outside the session contract.
#[must_use]
pub fn parse_gnome_keyring_environment(output: &str) -> Option<BTreeMap<String, String>> {
    const ALLOWED_KEYS: [&str; 4] = [
        "GNOME_KEYRING_CONTROL",
        "GPG_AGENT_INFO",
        "SSH_AUTH_SOCK",
        "SSH_AGENT_PID",
    ];
    let mut environment = BTreeMap::new();
    for assignment in output.lines().filter(|line| !line.is_empty()) {
        let (key, value) = assignment.split_once('=')?;
        let valid_value = match key {
            "GNOME_KEYRING_CONTROL" | "SSH_AUTH_SOCK" => Path::new(value).is_absolute(),
            "SSH_AGENT_PID" => {
                value.bytes().all(|byte| byte.is_ascii_digit())
                    && value.parse::<u32>().is_ok_and(|pid| pid > 0)
            }
            "GPG_AGENT_INFO" => {
                let mut fields = value.rsplitn(3, ':');
                let (Some(protocol), Some(pid), Some(socket)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    return None;
                };
                Path::new(socket).is_absolute()
                    && !pid.is_empty()
                    && pid.bytes().all(|byte| byte.is_ascii_digit())
                    && !protocol.is_empty()
                    && protocol.bytes().all(|byte| byte.is_ascii_digit())
            }
            _ => false,
        };
        if !ALLOWED_KEYS.contains(&key)
            || environment.contains_key(key)
            || value.is_empty()
            || value.chars().any(char::is_control)
            || !valid_value
        {
            return None;
        }
        environment.insert(key.to_owned(), value.to_owned());
    }
    Some(environment)
}

/// Pick the keyring whose backend a Plasma login would have used, so Chromium
/// derivatives decrypt the same cookies in both sessions. KWallet wins over
/// gnome-keyring when both exist, matching `resolve_kwallet_version`. An explicit
/// `FLAMEWM_BRAVE_PASSWORD_STORE` of `basic` or `none` opts out entirely.
#[must_use]
pub fn select_keyring(
    existing_env: &BTreeMap<String, String>,
    installed5: bool,
    installed6: bool,
    gnome_keyring: bool,
) -> Keyring {
    if matches!(browser_store_override(existing_env), Some("basic" | "none")) {
        return Keyring::Absent;
    }
    if let Some(version) = resolve_kwallet_version(existing_env, installed5, installed6) {
        return Keyring::KWallet(version);
    }
    if gnome_keyring {
        Keyring::GnomeKeyring
    } else {
        Keyring::Absent
    }
}

/// Session-wide desktop identity for every secret-store client.
///
/// Chromium (`base::nix::GetDesktopEnvironment` and the Freedesktop/Secret
/// Service key providers) and Electron pick their encryption backend from
/// `XDG_CURRENT_DESKTOP` plus `KDE_SESSION_VERSION`; an unknown desktop falls
/// back to a different backend than Plasma/GNOME used. Advertise the selected
/// keyring's desktop as a secondary token while keeping FlameWM primary, so
/// all browsers, Electron apps and libsecret clients agree with the profile's
/// original backend, including launches that bypass FlameWM's own launcher.
#[must_use]
pub fn keyring_desktop_identity(keyring: Keyring) -> BTreeMap<String, String> {
    let mut identity = BTreeMap::new();
    match keyring {
        Keyring::KWallet(version) => {
            identity.insert("XDG_CURRENT_DESKTOP".to_owned(), "FlameWM:KDE".to_owned());
            identity.insert("KDE_FULL_SESSION".to_owned(), "true".to_owned());
            identity.insert("KDE_SESSION_VERSION".to_owned(), version.to_owned());
        }
        Keyring::GnomeKeyring => {
            identity.insert("XDG_CURRENT_DESKTOP".to_owned(), "FlameWM:GNOME".to_owned());
        }
        Keyring::Absent => {}
    }
    identity
}

#[must_use]
pub fn gnome_keyring_installed() -> bool {
    gnome_keyring_installed_at(session_probe_cache(), Instant::now())
}

fn gnome_keyring_installed_at(cache: &Mutex<SessionProbeCache>, now: Instant) -> bool {
    let key = std::env::var_os("PATH");
    if let Some(value) = probe_fresh(&lock_or_recover(cache).gnome_keyring, &key, now) {
        return *value;
    }
    // Fail-open: a vanished/unreadable PATH component is simply not found,
    // exactly as the uncached scan behaved.
    let value = key.as_ref().is_some_and(|path| {
        std::env::split_paths(path).any(|dir| dir.join("gnome-keyring-daemon").is_file())
    });
    note_probe(&mut lock_or_recover(cache).gnome_keyring, key, value, now);
    value
}

fn flame_environment(
    paths: &SessionPaths,
    existing_env: &BTreeMap<String, String>,
    cursor_library_path: Option<&str>,
) -> BTreeMap<String, String> {
    // Empty values count as unset throughout, so `FOO=` never overrides a default.
    let non_empty = |key: &str| existing_env.get(key).filter(|value| !value.is_empty());
    let mut environment = cursor_environment(paths, existing_env, cursor_library_path);
    // An inherited FLAMEWM_CONFIG_DIR (isolated runs, tests) wins over the
    // session default; overwriting it sent the WM to ~/.config/flamewm.
    environment.insert(
        "FLAMEWM_CONFIG_DIR".to_owned(),
        non_empty("FLAMEWM_CONFIG_DIR")
            .cloned()
            .unwrap_or_else(|| paths.config_dir().display().to_string()),
    );
    environment.insert("FLAMEWM_DESKTOP".to_owned(), "FlameWM".to_owned());
    // FlameWM is its own desktop. A session that already established the
    // selected keyring's identity (`FlameWM:KDE` / `FlameWM:GNOME`) keeps that
    // secondary token when the WM rebuilds its child plan. An inherited KDE
    // identity from another desktop or display manager is never copied.
    let established_identity = non_empty("XDG_CURRENT_DESKTOP").filter(|value| {
        let mut parts = value.split(':');
        parts.next() == Some("FlameWM") && parts.any(|part| matches!(part, "KDE" | "GNOME"))
    });
    let desktop = established_identity.map_or("FlameWM", String::as_str);
    environment.insert("XDG_CURRENT_DESKTOP".to_owned(), desktop.to_owned());
    environment.insert("XDG_SESSION_DESKTOP".to_owned(), "flamewm".to_owned());
    // KService reads ${XDG_MENU_PREFIX}applications.menu when building KSycoca.
    environment.insert("XDG_MENU_PREFIX".to_owned(), "flamewm-".to_owned());
    if established_identity.is_some() && desktop.split(':').any(|part| part == "KDE") {
        for key in ["KDE_FULL_SESSION", "KDE_SESSION_VERSION"] {
            if let Some(value) = non_empty(key) {
                environment.insert(key.to_owned(), value.clone());
            }
        }
    }
    environment
}

/// `XCURSOR_SIZE`, `XCURSOR_THEME_CORE`, `XCURSOR_PATH` and the resolved `XCURSOR_THEME` of a
/// FlameWM session. Shared by the X11 session plan and the Wayland compositor, so both sessions
/// search the same roots and pick the same theme.
#[must_use]
pub fn cursor_environment(
    paths: &SessionPaths,
    existing_env: &BTreeMap<String, String>,
    cursor_library_path: Option<&str>,
) -> BTreeMap<String, String> {
    let non_empty = |key: &str| existing_env.get(key).filter(|value| !value.is_empty());
    let mut environment = BTreeMap::new();
    // Bundled authority first: explicit FLAMEWM_CURSOR_* wins, then existing
    // XCURSOR_*, then the bundled theme/size defaults.
    let requested_theme = non_empty("FLAMEWM_CURSOR_THEME")
        .or_else(|| non_empty("XCURSOR_THEME"))
        .map_or("", String::as_str);
    environment.insert(
        "XCURSOR_SIZE".to_owned(),
        non_empty("FLAMEWM_CURSOR_SIZE")
            .or_else(|| non_empty("XCURSOR_SIZE"))
            .cloned()
            .unwrap_or_else(|| CURSOR_SIZE.to_owned()),
    );
    environment.insert(
        "XCURSOR_THEME_CORE".to_owned(),
        existing_env
            .get("XCURSOR_THEME_CORE")
            .cloned()
            .unwrap_or_else(|| "1".to_owned()),
    );

    // Keep bundled themes first, then search standard XDG icon roots so the
    // themes shown by Settings remain usable when the login manager omits
    // XCURSOR_PATH. An explicit FlameWM cursor path stays isolated.
    let explicit_cursor_path = non_empty("FLAMEWM_CURSOR_PATH");
    let search_root = explicit_cursor_path
        .cloned()
        .unwrap_or_else(|| paths.cursor_search_root().display().to_string());
    let mut cursor_roots = vec![search_root];
    if explicit_cursor_path.is_none() {
        let xdg = flamewm_api::paths::XdgDirs::from_lookup(|key| {
            existing_env.get(key).map(std::ffi::OsString::from)
        });
        // Without a usable HOME, the session's config home still names the user's home.
        let data_home = xdg.data_dir().map(Path::to_path_buf).or_else(|| {
            paths
                .config_home
                .parent()
                .map(|home| home.join(".local/share"))
        });
        if let Some(data_home) = data_home {
            cursor_roots.push(data_home.join("icons").display().to_string());
        }
        for dir in xdg.data_dirs() {
            let root = dir.join("icons").display().to_string();
            if !cursor_roots.contains(&root) {
                cursor_roots.push(root);
            }
        }
    }
    if let Some(library_path) = cursor_library_path.filter(|value| !value.is_empty()) {
        for root in library_path.split(':').filter(|root| !root.is_empty()) {
            if !cursor_roots.iter().any(|existing| existing == root) {
                cursor_roots.push(root.to_owned());
            }
        }
    }
    let combined_cursor_path = cursor_roots.join(":");
    environment.insert(
        "XCURSOR_THEME".to_owned(),
        resolve_cursor_theme(requested_theme, &combined_cursor_path),
    );
    environment.insert("XCURSOR_PATH".to_owned(), combined_cursor_path);
    environment
}

/// Appearance markers for the env producer side: FLAMEWM_APPEARANCE and
/// FLAMEWM_DARK_MODE. Never synthesizes generic GTK_THEME/QT_STYLE_OVERRIDE
/// defaults; explicit inherited toolkit values pass through untouched.
/// The Qt channel is the owned XDG_CONFIG_DIRS prefix added by
/// [`appearance::plan_appearance`], not a style-override variable.
#[must_use]
pub fn appearance_environment(appearance: AppearanceMode) -> BTreeMap<String, String> {
    let dark = if appearance.prefers_dark() { "1" } else { "0" };
    BTreeMap::from([
        (
            "FLAMEWM_APPEARANCE".to_owned(),
            appearance.as_str().to_owned(),
        ),
        ("FLAMEWM_DARK_MODE".to_owned(), dark.to_owned()),
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupervisorPolicy {
    /// Restarts allowed inside one `restart_window_ms` window; the next exit gives up.
    pub maximum_restarts: u8,
    pub restart_window_ms: u64,
    pub initial_backoff_ms: u64,
    pub maximum_backoff_ms: u64,
    pub graceful_stop_ms: u64,
}

impl Default for SupervisorPolicy {
    fn default() -> Self {
        Self {
            maximum_restarts: 5,
            restart_window_ms: 60_000,
            initial_backoff_ms: 500,
            maximum_backoff_ms: 8_000,
            graceful_stop_ms: 1_500,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildExit {
    Success,
    ExitCode(i32),
    Signal(i32),
    SpawnFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupervisorDecision {
    SpawnNow,
    RestartAfter(u64),
    StopCleanly,
    GiveUp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSupervisorPolicy {
    policy: SupervisorPolicy,
    restarts: u8,
    window_started: Option<Instant>,
    window_restarts: u8,
    stopping: bool,
    gave_up: bool,
}

impl Default for ProcessSupervisorPolicy {
    fn default() -> Self {
        Self::new(SupervisorPolicy::default())
    }
}

impl ProcessSupervisorPolicy {
    #[must_use]
    pub const fn new(policy: SupervisorPolicy) -> Self {
        Self {
            policy,
            restarts: 0,
            window_started: None,
            window_restarts: 0,
            stopping: false,
            gave_up: false,
        }
    }

    #[must_use]
    pub const fn restarts(&self) -> u8 {
        self.restarts
    }

    #[must_use]
    pub const fn gave_up(&self) -> bool {
        self.gave_up
    }

    /// Spends the restart budget of a replacement, a fallback that takes over a slot. The
    /// supervisor never restarts such a child, so its exit is final for the slot and never
    /// respawns the plan it replaced.
    pub fn exhaust(&mut self) {
        self.gave_up = true;
    }

    pub fn request_stop(&mut self) -> SupervisorDecision {
        self.stopping = true;
        SupervisorDecision::StopCleanly
    }

    pub fn child_exited(&mut self, exit: ChildExit) -> SupervisorDecision {
        self.child_exited_at(exit, Instant::now())
    }

    /// Clock-injected form of [`Self::child_exited`]. A crash loop hits the per-window limit and
    /// gives up; a child that stays up for a full window starts a fresh window and backoff.
    pub fn child_exited_at(&mut self, _exit: ChildExit, now: Instant) -> SupervisorDecision {
        if self.stopping {
            return SupervisorDecision::StopCleanly;
        }
        let window = Duration::from_millis(self.policy.restart_window_ms);
        match self.window_started {
            Some(started) if now.saturating_duration_since(started) < window => {}
            _ => {
                self.window_started = Some(now);
                self.window_restarts = 0;
            }
        }
        if self.window_restarts >= self.policy.maximum_restarts {
            self.gave_up = true;
            return SupervisorDecision::GiveUp;
        }
        let delay = self.backoff_for(self.window_restarts);
        self.window_restarts = self.window_restarts.saturating_add(1);
        self.restarts = self.restarts.saturating_add(1);
        SupervisorDecision::RestartAfter(delay)
    }

    #[must_use]
    pub const fn graceful_stop_ms(&self) -> u64 {
        self.policy.graceful_stop_ms
    }

    #[must_use]
    fn backoff_for(&self, attempt: u8) -> u64 {
        let shift = u32::from(attempt.min(7));
        self.policy
            .initial_backoff_ms
            .saturating_mul(1_u64 << shift)
            .min(self.policy.maximum_backoff_ms)
    }
}

#[must_use]
pub fn default_paths_from_home(bindir: impl AsRef<Path>, home: impl AsRef<Path>) -> SessionPaths {
    let bindir = bindir.as_ref().to_path_buf();
    SessionPaths {
        data_root: bindir
            .parent()
            .unwrap_or_else(|| Path::new("/usr"))
            .join("share"),
        bindir,
        config_home: home.as_ref().join(".config"),
    }
}

/// Apply computed session environment to the current process. Centralizes
/// the single `std::env::set_var` owner. Rust 2024 marks it `unsafe` because
/// it races with `getenv` on other threads. The WM calls this at runtime from
/// its observer loop, after threads exist (Round 114a), so this is a known
/// unsound-in-principle exception, not a launch-time-only path. Replacing it
/// with per-child `Command::env` is the safe fix and is not done yet.
#[allow(unsafe_code)]
pub fn apply_current_process_env(vars: &std::collections::BTreeMap<String, String>) {
    for (key, value) in vars {
        // SAFETY: launcher single-threaded setup before thread spawn.
        unsafe { std::env::set_var(key, value) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kwallet_version_prefers_kde6_unless_explicitly_overridden() {
        let empty = BTreeMap::new();
        assert_eq!(resolve_kwallet_version(&empty, false, false), None);
        assert_eq!(resolve_kwallet_version(&empty, true, false), Some("5"));
        assert_eq!(resolve_kwallet_version(&empty, false, true), Some("6"));
        assert_eq!(resolve_kwallet_version(&empty, true, true), Some("6"));
        let explicit = BTreeMap::from([
            ("KDE_SESSION_VERSION".into(), "5".into()),
            ("XDG_CURRENT_DESKTOP".into(), "KDE".into()),
        ]);
        assert_eq!(resolve_kwallet_version(&explicit, true, true), Some("5"));
        let stale = BTreeMap::from([
            ("KDE_SESSION_VERSION".into(), "5".into()),
            ("XDG_CURRENT_DESKTOP".into(), "FlameWM".into()),
        ]);
        assert_eq!(resolve_kwallet_version(&stale, true, true), Some("6"));
        let selected = BTreeMap::from([
            ("KDE_SESSION_VERSION".into(), "5".into()),
            ("FLAMEWM_BRAVE_PASSWORD_STORE".into(), "kwallet6".into()),
        ]);
        assert_eq!(resolve_kwallet_version(&selected, true, true), Some("6"));
        let libsecret = BTreeMap::from([(
            "FLAMEWM_BRAVE_PASSWORD_STORE".into(),
            "gnome-libsecret".into(),
        )]);
        assert_eq!(resolve_kwallet_version(&libsecret, true, false), None);
    }

    #[test]
    fn keyring_prefers_kwallet_and_follows_installed_generation() {
        let empty = BTreeMap::new();
        assert_eq!(
            select_keyring(&empty, false, true, true),
            Keyring::KWallet("6")
        );
        assert_eq!(
            select_keyring(&empty, true, false, true),
            Keyring::KWallet("5")
        );
        assert_eq!(
            select_keyring(&empty, true, true, false),
            Keyring::KWallet("6")
        );
    }

    #[test]
    fn keyring_falls_back_to_gnome_and_honors_opt_out() {
        let empty = BTreeMap::new();
        assert_eq!(
            select_keyring(&empty, false, false, true),
            Keyring::GnomeKeyring
        );
        assert_eq!(select_keyring(&empty, false, false, false), Keyring::Absent);
        let basic = BTreeMap::from([(
            "FLAMEWM_BRAVE_PASSWORD_STORE".to_owned(),
            "basic".to_owned(),
        )]);
        assert_eq!(select_keyring(&basic, true, true, true), Keyring::Absent);
        let libsecret = BTreeMap::from([(
            "FLAMEWM_BRAVE_PASSWORD_STORE".to_owned(),
            "gnome-libsecret".to_owned(),
        )]);
        assert_eq!(
            select_keyring(&libsecret, true, true, true),
            Keyring::GnomeKeyring
        );
        let pinned = BTreeMap::from([(
            "FLAMEWM_BRAVE_PASSWORD_STORE".to_owned(),
            "kwallet5".to_owned(),
        )]);
        assert_eq!(
            select_keyring(&pinned, true, true, true),
            Keyring::KWallet("5")
        );
        let generic = BTreeMap::from([(
            "FLAMEWM_BROWSER_PASSWORD_STORE".to_owned(),
            "gnome-libsecret".to_owned(),
        )]);
        assert_eq!(
            select_keyring(&generic, true, true, true),
            Keyring::GnomeKeyring
        );
    }

    #[test]
    fn keyring_desktop_identity_selects_the_same_backend_for_every_client() {
        let kde = keyring_desktop_identity(Keyring::KWallet("6"));
        assert_eq!(
            kde.get("XDG_CURRENT_DESKTOP").map(String::as_str),
            Some("FlameWM:KDE")
        );
        assert_eq!(
            kde.get("KDE_SESSION_VERSION").map(String::as_str),
            Some("6")
        );
        assert_eq!(
            kde.get("KDE_FULL_SESSION").map(String::as_str),
            Some("true")
        );
        let gnome = keyring_desktop_identity(Keyring::GnomeKeyring);
        assert_eq!(
            gnome.get("XDG_CURRENT_DESKTOP").map(String::as_str),
            Some("FlameWM:GNOME")
        );
        assert!(!gnome.contains_key("KDE_SESSION_VERSION"));
        assert!(keyring_desktop_identity(Keyring::Absent).is_empty());
    }

    #[test]
    fn gnome_keyring_start_environment_accepts_only_validated_assignments() {
        assert_eq!(
            parse_gnome_keyring_environment(
                "GNOME_KEYRING_CONTROL=/run/user/1000/keyring\nGPG_AGENT_INFO=/run/user/1000/keyring/gpg:0:1\nSSH_AUTH_SOCK=/run/user/1000/keyring/ssh\nSSH_AGENT_PID=1234\n"
            ),
            Some(BTreeMap::from([
                (
                    "GNOME_KEYRING_CONTROL".to_owned(),
                    "/run/user/1000/keyring".to_owned()
                ),
                (
                    "GPG_AGENT_INFO".to_owned(),
                    "/run/user/1000/keyring/gpg:0:1".to_owned()
                ),
                (
                    "SSH_AUTH_SOCK".to_owned(),
                    "/run/user/1000/keyring/ssh".to_owned()
                ),
                ("SSH_AGENT_PID".to_owned(), "1234".to_owned())
            ]))
        );

        for malformed in [
            "not-an-assignment",
            "LD_PRELOAD=/tmp/untrusted",
            "SSH_AUTH_SOCK=relative/socket",
            "GPG_AGENT_INFO=relative/gpg:123:1",
            "GPG_AGENT_INFO=/run/user/1000/keyring/gpg:pid:1",
            "SSH_AGENT_PID=0",
            "SSH_AGENT_PID=-1",
            "SSH_AGENT_PID=+1234",
            "SSH_AGENT_PID=12x",
            "SSH_AGENT_PID=4294967296",
            "SSH_AUTH_SOCK=/tmp/socket\nSSH_AUTH_SOCK=/tmp/other",
            "SSH_AUTH_SOCK=/tmp/socket\0suffix",
        ] {
            assert_eq!(parse_gnome_keyring_environment(malformed), None);
        }
    }

    #[test]
    fn kwallet_service_alias_does_not_count_as_a_five_install() {
        // Real Plasma 6 service file.
        let alias = "[D-BUS Service]\nName=org.kde.kwalletd5\nExec=/usr/bin/kwalletd6\n";
        assert!(service_text_runs(alias, "kwalletd6"));
        assert!(!service_text_runs(alias, "kwalletd5"));
        let real5 = "[D-BUS Service]\nName=org.kde.kwalletd5\nExec=/usr/bin/kwalletd5\n";
        assert!(service_text_runs(real5, "kwalletd5"));
        assert!(!service_text_runs(real5, "kwalletd6"));
    }

    #[test]
    fn generic_session_environment_does_not_inherit_kde_session_identity() {
        let paths = default_paths_from_home("/usr/bin", "/home/test");
        let env = BTreeMap::from([
            ("KDE_FULL_SESSION".to_owned(), "true".to_owned()),
            ("KDE_SESSION_VERSION".to_owned(), "7".to_owned()),
            ("KDE_SESSION_UID".to_owned(), "1000".to_owned()),
            ("XDG_CURRENT_DESKTOP".to_owned(), "KDE".to_owned()),
        ]);
        let plan = build_launch_plan(&paths, &[], &env);
        let session = &plan.processes[0].environment;
        assert_eq!(
            session.get("XDG_CURRENT_DESKTOP").map(String::as_str),
            Some("FlameWM")
        );
        for key in ["KDE_FULL_SESSION", "KDE_SESSION_VERSION", "KDE_SESSION_UID"] {
            assert!(!session.contains_key(key), "generic session contains {key}");
        }
    }

    #[test]
    fn established_keyring_identity_survives_replanning_children() {
        let paths = default_paths_from_home("/usr/bin", "/home/test");
        let env = BTreeMap::from([
            ("XDG_CURRENT_DESKTOP".to_owned(), "FlameWM:KDE".to_owned()),
            ("KDE_FULL_SESSION".to_owned(), "true".to_owned()),
            ("KDE_SESSION_VERSION".to_owned(), "6".to_owned()),
        ]);
        let plan = build_launch_plan(&paths, &[], &env);
        let session = &plan.processes[0].environment;
        assert_eq!(
            session.get("XDG_CURRENT_DESKTOP").map(String::as_str),
            Some("FlameWM:KDE")
        );
        assert_eq!(
            session.get("KDE_SESSION_VERSION").map(String::as_str),
            Some("6")
        );
        // A non-leading or foreign KDE identity is still not inherited.
        let foreign = BTreeMap::from([
            ("XDG_CURRENT_DESKTOP".to_owned(), "KDE:FlameWM".to_owned()),
            ("KDE_SESSION_VERSION".to_owned(), "6".to_owned()),
        ]);
        let plan = build_launch_plan(&paths, &[], &foreign);
        assert_eq!(
            plan.processes[0]
                .environment
                .get("XDG_CURRENT_DESKTOP")
                .map(String::as_str),
            Some("FlameWM")
        );
    }

    #[test]
    fn launch_plan_contains_only_flamewm_owned_processes() {
        let paths = default_paths_from_home("/usr/bin", "/home/test");
        let plan = build_launch_plan(&paths, &[], &BTreeMap::new());
        assert_eq!(plan.processes.len(), 3);
        assert_eq!(plan.processes[0].role, SessionRole::WindowManager);
        assert_eq!(plan.processes[0].program, paths.flamewm_binary());
        assert_eq!(plan.processes[1].role, SessionRole::Desktop);
        assert_eq!(plan.processes[1].program, paths.desktop_binary());
        assert_eq!(plan.processes[1].arguments, Vec::<String>::new());
        assert!(plan.processes[1].required);
        assert_eq!(plan.processes[2].role, SessionRole::Shell);
        assert_eq!(plan.processes[2].program, paths.shell_binary());
        assert_eq!(plan.processes[2].arguments, Vec::<String>::new());
        assert!(plan.processes[2].required);
    }

    #[test]
    fn config_directory_override_cannot_be_injected_through_passthrough() {
        let paths = default_paths_from_home("/usr/bin", "/home/test");
        let passthrough = vec!["--replace".to_owned(), "--config-dir=/tmp/evil".to_owned()];
        let plan = build_launch_plan(&paths, &passthrough, &BTreeMap::new());
        assert_eq!(plan.processes[0].arguments, vec!["--replace"]);
    }

    #[test]
    fn bundled_cursor_authority_defaults_and_overrides() {
        let root = cursor_test_root("launch-plan");
        let mut paths = default_paths_from_home("/usr/bin", "/home/test");
        paths.data_root = root.clone();
        let system_data = cursor_test_root("isolated-data");
        let cursor_path = format!(
            "{}:/home/test/.local/share/icons:{}/icons",
            root.join("icons").display(),
            system_data.display()
        );
        let existing = BTreeMap::from([(
            "XDG_DATA_DIRS".to_owned(),
            system_data.display().to_string(),
        )]);
        let plan = build_launch_plan(&paths, &[], &existing);
        let environment = &plan.processes[0].environment;
        assert_eq!(
            environment.get("XCURSOR_THEME").map(String::as_str),
            Some(CURSOR_THEME_ID)
        );
        assert_eq!(
            environment.get("XCURSOR_SIZE").map(String::as_str),
            Some(CURSOR_SIZE)
        );
        assert_eq!(
            environment.get("XCURSOR_PATH").map(String::as_str),
            Some(cursor_path.as_str())
        );
        // No host inherit: an existing XCURSOR_PATH is ignored.
        let mut existing = existing.clone();
        existing.insert("XCURSOR_PATH".to_owned(), "/tmp/host".to_owned());
        let plan = build_launch_plan(&paths, &[], &existing);
        assert_eq!(
            plan.processes[0]
                .environment
                .get("XCURSOR_PATH")
                .map(String::as_str),
            Some(cursor_path.as_str())
        );
        let system = cursor_test_root("system-icons");
        install_cursor_theme(&system.join("icons"), "AptCursor");
        let existing = BTreeMap::from([
            ("XDG_DATA_DIRS".to_owned(), system.display().to_string()),
            ("XCURSOR_THEME".to_owned(), "AptCursor".to_owned()),
        ]);
        let plan = build_launch_plan(&paths, &[], &existing);
        let environment = &plan.processes[0].environment;
        assert_eq!(
            environment.get("XCURSOR_THEME").map(String::as_str),
            Some("AptCursor")
        );
        assert!(environment["XCURSOR_PATH"].contains(&system.join("icons").display().to_string()));
        let _ = std::fs::remove_dir_all(&system);
        // FLAMEWM_CURSOR_* explicit overrides win.
        let mut existing = BTreeMap::new();
        existing.insert("FLAMEWM_CURSOR_THEME".to_owned(), "Custom".to_owned());
        existing.insert("FLAMEWM_CURSOR_SIZE".to_owned(), "32".to_owned());
        existing.insert(
            "FLAMEWM_CURSOR_PATH".to_owned(),
            "/tmp/stage/icons".to_owned(),
        );
        let plan = build_launch_plan(&paths, &[], &existing);
        let environment = &plan.processes[0].environment;
        // "Custom" is not installed under the stage root: falls back to the bundled theme.
        assert_eq!(
            environment.get("XCURSOR_THEME").map(String::as_str),
            Some(CURSOR_THEME_ID)
        );
        assert_eq!(
            environment.get("XCURSOR_SIZE").map(String::as_str),
            Some("32")
        );
        assert_eq!(
            environment.get("XCURSOR_PATH").map(String::as_str),
            Some("/tmp/stage/icons")
        );
        let _ = std::fs::remove_dir_all(&system_data);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cursor_theme_core_and_library_fallback_are_explicit() {
        let paths = default_paths_from_home("/usr/bin", "/home/test");
        let plan = build_launch_plan_with_cursor_library_path(
            &paths,
            &[],
            &BTreeMap::new(),
            Some("/usr/share/icons:/usr/share/pixmaps"),
        );
        let environment = &plan.processes[0].environment;
        assert_eq!(
            environment.get("XCURSOR_THEME_CORE").map(String::as_str),
            Some("1")
        );
        let cursor_path = environment.get("XCURSOR_PATH").expect("cursor search path");
        assert!(cursor_path.contains("/usr/share/icons"));
        assert!(cursor_path.ends_with("/usr/share/pixmaps"));
    }

    #[test]
    fn appearance_overlay_marks_identity_without_toolkit_defaults() {
        let overlay = appearance_environment(AppearanceMode::Dark);
        assert_eq!(
            overlay.get("FLAMEWM_APPEARANCE").map(String::as_str),
            Some("dark")
        );
        assert_eq!(
            overlay.get("FLAMEWM_DARK_MODE").map(String::as_str),
            Some("1")
        );
        // No generic toolkit defaults even when themes are installed.
        assert!(!overlay.contains_key("GTK_THEME"));
        assert!(!overlay.contains_key("QT_STYLE_OVERRIDE"));
        // Negative control: Breeze plugin present + QML absent + no explicit
        // override => no QT_STYLE_OVERRIDE exported for ordinary plans.
        let existing = BTreeMap::new();
        let paths = default_paths_from_home("/usr/bin", "/home/test");
        let plan =
            build_launch_plan_with_appearance(&paths, &[], &existing, None, AppearanceMode::Dark);
        let environment = &plan.processes[0].environment;
        assert_eq!(
            environment.get("FLAMEWM_DESKTOP").map(String::as_str),
            Some("FlameWM")
        );
        assert_eq!(
            environment.get("FLAMEWM_APPEARANCE").map(String::as_str),
            Some("dark")
        );
        assert!(!environment.contains_key("GTK_THEME"));
        assert!(!environment.contains_key("QT_STYLE_OVERRIDE"));
        // Decision (B6): the Qt channel is an owned kdeglobals reached through
        // an XDG_CONFIG_DIRS prefix. QT_QPA_PLATFORMTHEME=kde is set only when
        // the KDE platform theme plugin is installed and no value is inherited.
        // GTK_THEME and QT_STYLE_OVERRIDE stay forbidden.
        let kde_plugin = kde_platform_theme_installed(&existing);
        match environment.get("XDG_CONFIG_DIRS") {
            Some(xdg) => {
                assert!(kde_plugin, "owned kdeglobals channel needs the KDE plugin");
                assert!(xdg.starts_with(&format!("{}:", owned_appearance_root(&paths).display())));
            }
            None => assert!(!kde_plugin, "owned kdeglobals channel"),
        }
        let expected_theme = kde_plugin.then_some("kde");
        assert_eq!(
            environment.get("QT_QPA_PLATFORMTHEME").map(String::as_str),
            expected_theme
        );
        // An inherited explicit platform theme is never overlaid.
        let explicit = BTreeMap::from([("QT_QPA_PLATFORMTHEME".to_owned(), "fusion".to_owned())]);
        let plan =
            build_launch_plan_with_appearance(&paths, &[], &explicit, None, AppearanceMode::Dark);
        assert!(
            !plan.processes[0]
                .environment
                .contains_key("QT_QPA_PLATFORMTHEME")
        );
    }

    fn install_cursor_theme(root: &std::path::Path, name: &str) {
        let cursors = root.join(name).join("cursors");
        std::fs::create_dir_all(&cursors).expect("theme dir");
        std::fs::write(cursors.join("left_ptr"), b"Xcur").expect("pointer fixture");
    }

    fn cursor_test_root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "flamewm-cursor-resolve-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("test root");
        root
    }

    #[test]
    fn cursor_theme_resolution_order_and_fallback_chain() {
        let root = cursor_test_root("chain");
        let search = root.display().to_string();
        // Nothing installed: bundled Breeze.
        assert_eq!(resolve_cursor_theme("", &search), CURSOR_THEME_ID);
        assert_eq!(resolve_cursor_theme("Missing", &search), CURSOR_THEME_ID);
        // Detect-only MacTahoe is never auto-selected, only by explicit name.
        install_cursor_theme(&root, MACTAHOE_CURSOR_THEME_ID);
        assert_eq!(resolve_cursor_theme("", &search), CURSOR_THEME_ID);
        assert_eq!(
            resolve_cursor_theme(MACTAHOE_CURSOR_THEME_ID, &search),
            MACTAHOE_CURSOR_THEME_ID
        );
        // Explicit installed theme wins.
        install_cursor_theme(&root, "Custom");
        assert_eq!(resolve_cursor_theme("Custom", &search), "Custom");
        // A directory without a cursors/ subdir is a broken theme and never selected.
        std::fs::create_dir_all(root.join("Broken")).expect("broken theme");
        assert_eq!(resolve_cursor_theme("Broken", &search), CURSOR_THEME_ID);
        // Path-like names never resolve outside the search roots.
        assert_eq!(resolve_cursor_theme("../Custom", &search), CURSOR_THEME_ID);
        let _ = std::fs::remove_dir_all(&root);
        // Fallback order without the bundled theme: breeze_cursors, then Adwaita.
        let fallback = cursor_test_root("fallback-order");
        let fallback_search = fallback.display().to_string();
        install_cursor_theme(&fallback, "Adwaita");
        install_cursor_theme(&fallback, "Oxygen_Black");
        assert_eq!(resolve_cursor_theme("", &fallback_search), "Adwaita");
        install_cursor_theme(&fallback, BREEZE_CURSOR_THEME_ID);
        assert_eq!(
            resolve_cursor_theme("", &fallback_search),
            BREEZE_CURSOR_THEME_ID
        );
        let _ = std::fs::remove_dir_all(&fallback);
    }

    #[test]
    fn cursor_reload_decision_compares_resolved_theme_to_applied_theme() {
        let root = cursor_test_root("reload-decision");
        let search = root.display().to_string();
        install_cursor_theme(&root, "Custom");
        assert_eq!(
            cursor_theme_reload(None, "Custom", &search).as_deref(),
            Some("Custom")
        );
        assert_eq!(cursor_theme_reload(Some("Custom"), "Custom", &search), None);

        let fallback = resolve_cursor_theme("Missing", &search);
        assert_eq!(
            cursor_theme_reload(Some(&fallback), "Missing", &search),
            None
        );
        assert_eq!(
            cursor_theme_reload(Some("Other"), "Missing", &search).as_deref(),
            Some(fallback.as_str())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cursor_families_reject_lookalikes_and_variant_selection_is_stable() {
        assert_eq!(
            cursor_theme_family("MacTahoe-dark-cursors"),
            Some(CursorThemeFamily::MacTahoe)
        );
        assert_eq!(
            cursor_theme_family("MacTahoe_Dark"),
            Some(CursorThemeFamily::MacTahoe)
        );
        assert_eq!(
            cursor_theme_family("Oxygen_Black"),
            Some(CursorThemeFamily::Oxygen)
        );
        assert_eq!(
            cursor_theme_family("oxy-white"),
            Some(CursorThemeFamily::Oxygen)
        );
        for unknown in [
            "MacTahoeX",
            "Oxygenated",
            "oxywhatever",
            "Bibata",
            "../Oxygen",
        ] {
            assert_eq!(cursor_theme_family(unknown), None);
        }
        let root = cursor_test_root("variants");
        install_cursor_theme(&root, "Oxygen_White");
        install_cursor_theme(&root, "Oxygen_Black");
        let search = root.display().to_string();
        // Detect-only families are never auto-selected.
        assert_eq!(resolve_cursor_theme("", &search), CURSOR_THEME_ID);
        install_cursor_theme(&root, "MacTahoe_Dark");
        install_cursor_theme(&root, MACTAHOE_CURSOR_THEME_ID);
        assert_eq!(resolve_cursor_theme("", &search), CURSOR_THEME_ID);
        assert_eq!(
            resolve_cursor_theme("Oxygen_White", &search),
            "Oxygen_White"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bundled_cursor_themes_cover_the_standard_names() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for theme in [
            repo.join("assets/cursors"),
            repo.join("assets/themes/cursors/MacTahoe-dark-cursors"),
        ] {
            for name in STANDARD_CURSOR_NAMES {
                assert!(
                    theme.join("cursors").join(name).is_file(),
                    "{} missing {name}",
                    theme.display()
                );
            }
        }
    }

    #[test]
    fn cursor_alias_fallback_covers_standard_names_only_through_targets() {
        let root = cursor_test_root("alias-fallback");
        let theme = root.join("AliasOnly");
        std::fs::create_dir_all(theme.join("cursors")).expect("cursors dir");
        std::fs::write(theme.join("cursors/left_ptr"), b"x").expect("left_ptr");
        assert!(
            cursor_covers(&theme, "default"),
            "default must alias left_ptr"
        );
        assert!(
            !cursor_covers(&theme, "pointer"),
            "pointer has no raw file or target"
        );
        assert!(
            !cursor_covers(&theme, "not-allowed"),
            "unmapped name must miss"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cursor_theme_search_path_accepts_multiple_roots() {
        let first = cursor_test_root("multi-a");
        let second = cursor_test_root("multi-b");
        install_cursor_theme(&second, "Custom");
        let search = format!("{}:{}", first.display(), second.display());
        assert_eq!(resolve_cursor_theme("Custom", &search), "Custom");
        assert_eq!(
            resolve_cursor_theme("Custom", &first.display().to_string()),
            CURSOR_THEME_ID
        );
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    #[test]
    fn session_env_and_resolver_agree_on_installed_bundled_theme() {
        let root = cursor_test_root("env");
        // Session search root is <data_root>/icons. Installed MacTahoe is detect-only.
        install_cursor_theme(&root.join("icons"), MACTAHOE_CURSOR_THEME_ID);
        install_cursor_theme(&root.join("icons"), CURSOR_THEME_ID);
        let paths = SessionPaths {
            bindir: "/usr/bin".into(),
            config_home: "/home/test/.config".into(),
            data_root: root.clone(),
        };
        let plan = build_launch_plan(&paths, &[], &BTreeMap::new());
        let environment = &plan.processes[0].environment;
        assert_eq!(
            environment.get("XCURSOR_THEME").map(String::as_str),
            Some(CURSOR_THEME_ID)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unchanged_cursor_request_skips_search_path_stats_until_revalidation() {
        let root = cursor_test_root("steady-cache");
        install_cursor_theme(&root, "Cached");
        let search = root.display().to_string();
        let cache = Mutex::new(CursorThemeCache::default());
        let at = Instant::now();

        // A steady request resolves once and records the check.
        assert_eq!(
            cursor_theme_reload_cached(&cache, Some("Cached"), "Cached", &search, at),
            None
        );

        // Removing the theme makes a real resolution fall back. Inside the window the unchanged
        // request reuses the cached decision instead of statting the search path again.
        std::fs::remove_dir_all(root.join("Cached")).expect("remove theme");
        assert_eq!(
            cursor_theme_reload_cached(
                &cache,
                Some("Cached"),
                "Cached",
                &search,
                at + Duration::from_secs(1)
            ),
            None
        );

        // Bounded revalidation eventually notices the uninstalled theme.
        let fallback = resolve_cursor_theme("Cached", &search);
        assert_ne!(fallback, "Cached");
        assert_eq!(
            cursor_theme_reload_cached(
                &cache,
                Some("Cached"),
                "Cached",
                &search,
                at + CURSOR_REVALIDATION_INTERVAL + Duration::from_secs(1)
            )
            .as_deref(),
            Some(fallback.as_str())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn changed_cursor_request_bypasses_revalidation_cache() {
        let root = cursor_test_root("changed-request");
        install_cursor_theme(&root, "First");
        let search = root.display().to_string();
        let cache = Mutex::new(CursorThemeCache::default());
        let at = Instant::now();

        let first = cursor_theme_reload_cached(&cache, None, "First", &search, at);
        assert_eq!(first.as_deref(), Some("First"));

        // A different request is resolved at once, even inside the revalidation window.
        std::fs::remove_dir_all(root.join("First")).expect("remove first");
        install_cursor_theme(&root, "Second");
        let changed = cursor_theme_reload_cached(
            &cache,
            first.as_deref(),
            "Second",
            &search,
            at + Duration::from_millis(1),
        );
        assert_eq!(changed.as_deref(), Some("Second"));

        // An uninstalled request is never cached: its fallback is reported immediately.
        let fallback = resolve_cursor_theme("Missing", &search);
        assert_eq!(
            cursor_theme_reload_cached(
                &cache,
                changed.as_deref(),
                "Missing",
                &search,
                at + Duration::from_millis(2)
            )
            .as_deref(),
            Some(fallback.as_str())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn uninstalled_steady_request_keeps_retrying_inside_revalidation_window() {
        let root = cursor_test_root("steady-fallback");
        let search = root.display().to_string();
        let cache = Mutex::new(CursorThemeCache::default());
        let at = Instant::now();
        let fallback = resolve_cursor_theme("Missing", &search);
        assert_ne!(fallback, "Missing");

        // applied == requested, but the request resolves to a fallback: no call may be cached
        // away, or the caller's retry on the next settings sync would be cancelled.
        for ms in [0, 1, 2] {
            assert_eq!(
                cursor_theme_reload_cached(
                    &cache,
                    Some("Missing"),
                    "Missing",
                    &search,
                    at + Duration::from_millis(ms)
                )
                .as_deref(),
                Some(fallback.as_str())
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restart_policy_is_bounded() {
        let mut supervisor = ProcessSupervisorPolicy::default();
        let mut delays = Vec::new();
        for _ in 0..5 {
            if let SupervisorDecision::RestartAfter(delay) =
                supervisor.child_exited(ChildExit::ExitCode(1))
            {
                delays.push(delay);
            }
        }
        assert_eq!(delays, vec![500, 1_000, 2_000, 4_000, 8_000]);
        assert_eq!(
            supervisor.child_exited(ChildExit::ExitCode(1)),
            SupervisorDecision::GiveUp
        );
    }

    #[test]
    fn restart_limit_is_per_window_and_healthy_runs_reset_it() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut supervisor = ProcessSupervisorPolicy::default();
        // A crash loop inside one minute: five restarts, then give up.
        for ms in [0, 100, 200, 300, 400] {
            assert!(matches!(
                supervisor.child_exited_at(ChildExit::ExitCode(1), at(ms)),
                SupervisorDecision::RestartAfter(_)
            ));
        }
        assert_eq!(
            supervisor.child_exited_at(ChildExit::ExitCode(1), at(500)),
            SupervisorDecision::GiveUp
        );
        assert!(supervisor.gave_up());

        // Five crashes spread over an hour, each after a healthy minute, never trip the guard
        // and restart at the initial backoff.
        let mut healthy = ProcessSupervisorPolicy::default();
        for n in 0..10_u64 {
            assert_eq!(
                healthy.child_exited_at(ChildExit::ExitCode(1), at(n * 61_000)),
                SupervisorDecision::RestartAfter(500)
            );
        }
        assert!(!healthy.gave_up());
        assert_eq!(healthy.restarts(), 10);
    }
}
