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
pub mod component_reload;
pub mod cursor_fallback;
pub mod diagnostics;
pub mod display_layout;
pub mod display_order;
mod exec_line;
pub mod session_scope;
pub mod unit_identity;
pub use appearance::{
    AppearancePlan, AppearanceProbe, Toolkit, ToolkitStatus, gtk3_theme_name,
    kde_platform_theme_installed, materialize_owned_files, owned_appearance_root, plan_appearance,
    resolve_startup_appearance,
};
use cursor_fallback::{cursor_fallback_root, fallback_theme_valid};
mod app_identity;
pub use app_identity::{
    DESKTOP_STARTUP_ID_ENV, apply_app_identity, desktop_startup_id, identity_variables,
};
pub use exec_line::{tokenize_exec, unescape_string_value};

/// Default cursor: the bundled Breeze theme (LGPL-3.0, `assets/cursors`).
/// Also the final fallback, and the id used for explicit saved selections from earlier builds.
/// Environment variable carrying the compositor's Wayland socket name to every child. Children that
/// run on `XWayland` have `WAYLAND_DISPLAY` removed, so this is the only way they learn the socket.
/// Consumers must check the socket is live before using it.
pub const WAYLAND_SOCKET_HINT_ENV: &str = "FLAMEWM_WAYLAND_DISPLAY";

/// Exit status of `flamewm-lock` when it refuses before taking any lock, because its PAM service is
/// unusable (`EX_CONFIG` from sysexits). A supervisor that sees it on the first launch knows nothing
/// holds the session: it clears the locked state and tells the user. Every other exit may come from
/// a locker that holds the session, so it is respawned.
pub const LOCK_REFUSED_EXIT_CODE: u8 = 78;
/// Notice title for a refused lock; the session stays unlocked.
pub const LOCK_REFUSED_SUMMARY: &str = "Could not lock the session";
/// Notice body for a refused lock.
pub const LOCK_REFUSED_DETAIL: &str = "The lock screen's PAM service (flamewm-lock) is missing or incomplete in /etc/pam.d or /usr/lib/pam.d. Add it, then lock again.";

/// Whether a `flamewm-lock` exit code (`None` when a signal ended the process) is the pre-lock refusal.
#[must_use]
pub fn lock_exit_refused(code: Option<i32>) -> bool {
    code == Some(i32::from(LOCK_REFUSED_EXIT_CODE))
}

/// True inside a Wayland session, including for `XWayland` clients, which only see the hint.
#[must_use]
pub fn is_wayland_session() -> bool {
    std::env::var_os(WAYLAND_SOCKET_HINT_ENV).is_some()
}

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

/// Select the KWallet generation for the session's keyring daemon without inspecting wallet
/// secrets. An inherited Plasma identity wins, then the installed daemons. If both generations
/// exist, KWallet6 is chosen.
#[must_use]
pub fn resolve_kwallet_version(
    existing_env: &BTreeMap<String, String>,
    installed5: bool,
    installed6: bool,
) -> Option<&'static str> {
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
        // service is often an alias whose Exec is kwalletd6), so the newer one wins.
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

/// The secret store a FlameWM session shares with the applications it launches.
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

/// Pick the keyring whose backend a Plasma login would have used, so applications that encrypt
/// with the desktop's secret store read the same data in both sessions. KWallet wins over
/// gnome-keyring when both exist, matching `resolve_kwallet_version`.
#[must_use]
pub fn select_keyring(
    existing_env: &BTreeMap<String, String>,
    installed5: bool,
    installed6: bool,
    gnome_keyring: bool,
) -> Keyring {
    if let Some(version) = resolve_kwallet_version(existing_env, installed5, installed6) {
        return Keyring::KWallet(version);
    }
    if gnome_keyring {
        Keyring::GnomeKeyring
    } else {
        Keyring::Absent
    }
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
    // FlameWM is its own desktop. Advertising KDE here causes KDE-only
    // autostarts (notably KScreen) to compete for RandR ownership when an
    // application activates KDE services such as Dolphin's Open With dialog.
    // Desktop-specific KDE MIME defaults are bridged individually by flamewm-session, not through
    // global impersonation. Applications get the Plasma identity per launch (`apply_app_identity`).
    environment.insert("XDG_CURRENT_DESKTOP".to_owned(), "FlameWM".to_owned());
    environment.insert("XDG_SESSION_DESKTOP".to_owned(), "flamewm".to_owned());
    // KService reads ${XDG_MENU_PREFIX}applications.menu when building KSycoca.
    environment.insert("XDG_MENU_PREFIX".to_owned(), "flamewm-".to_owned());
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
        non_empty("XCURSOR_THEME_CORE")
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
    let resolved_theme = resolve_cursor_theme(requested_theme, &cursor_roots.join(":"));
    // The runtime `default` theme goes first so a fallback to `default` inherits the selection.
    // An explicit FlameWM cursor path stays isolated and gets no fallback root.
    if explicit_cursor_path.is_none() && fallback_theme_valid(&resolved_theme) {
        if let Some(root) = cursor_fallback_root(non_empty("XDG_RUNTIME_DIR").map(String::as_str)) {
            cursor_roots.insert(0, root.display().to_string());
        }
    }
    environment.insert("XCURSOR_THEME".to_owned(), resolved_theme);
    environment.insert("XCURSOR_PATH".to_owned(), cursor_roots.join(":"));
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
mod tests;
