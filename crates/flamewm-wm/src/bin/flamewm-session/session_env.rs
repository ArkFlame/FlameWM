use super::*;
use flamewm_wm_x11::startup_safety::{KILL_REAP_LIMIT, reap_after_kill};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn add_app_compatibility_environment(
    processes: &mut [ProcessPlan],
    existing_env: &BTreeMap<String, String>,
) {
    let (installed5, installed6) = installed_kwallet_generations();
    if let Some(version) = resolve_kwallet_version(existing_env, installed5, installed6) {
        // The explicit Brave compatibility overlay and PAM handoff need the
        // selected generation; generic session children do not impersonate KDE.
        for process in processes {
            process
                .environment
                .insert("KDE_SESSION_VERSION".to_owned(), version.to_owned());
        }
    }
}

pub(super) fn add_keyring_environment(
    processes: &mut [ProcessPlan],
    keyring_environment: &BTreeMap<String, String>,
) {
    for process in processes {
        process.environment.extend(keyring_environment.clone());
    }
}

/// `KWallet` is unlocked by the PAM handoff above. Without it, start gnome-keyring the way
/// cosmic-session does so libsecret clients find a Secret Service. Never touches wallets.
pub(super) fn start_session_keyring(keyring: Keyring) -> BTreeMap<String, String> {
    start_session_keyring_with(keyring, || {
        output_bounded(
            Command::new("gnome-keyring-daemon")
                .args(["--start", "--components=pkcs11,secrets,ssh"]),
            PRE_WM_COMMAND_LIMIT,
        )
    })
}

pub(super) fn start_session_keyring_with(
    keyring: Keyring,
    start: impl FnOnce() -> std::io::Result<Output>,
) -> BTreeMap<String, String> {
    match keyring {
        Keyring::KWallet(version) => {
            eprintln!("{SESSION_LOG_PREFIX}: keyring: KWallet {version} (PAM handoff only)");
            BTreeMap::new()
        }
        Keyring::GnomeKeyring => match start() {
            Ok(output) if output.status.success() => {
                let environment = std::str::from_utf8(&output.stdout)
                    .ok()
                    .and_then(parse_gnome_keyring_environment);
                if let Some(environment) = environment {
                    eprintln!("{SESSION_LOG_PREFIX}: keyring: gnome-keyring started");
                    return environment;
                }
                eprintln!(
                    "{SESSION_LOG_PREFIX}: keyring: gnome-keyring returned invalid startup environment"
                );
                BTreeMap::new()
            }
            Ok(output) => {
                eprintln!(
                    "{SESSION_LOG_PREFIX}: keyring: gnome-keyring failed: {}",
                    output.status
                );
                BTreeMap::new()
            }
            Err(error) => {
                eprintln!("{SESSION_LOG_PREFIX}: keyring: gnome-keyring: {error}");
                BTreeMap::new()
            }
        },
        Keyring::Absent => {
            eprintln!(
                "{SESSION_LOG_PREFIX}: keyring: none installed; browsers use their own store"
            );
            BTreeMap::new()
        }
    }
}

pub(super) const ALLOCATOR_TUNING: [(&str, &str); 3] = [
    ("MALLOC_ARENA_MAX", "2"),
    ("MALLOC_TRIM_THRESHOLD_", "131072"),
    ("MALLOC_MMAP_THRESHOLD_", "131072"),
];

/// Allocator-tuning pairs whose key is not already set; a user-provided value always wins.
pub(super) fn allocator_tuning_defaults(
    is_set: impl Fn(&str) -> bool,
) -> Vec<(&'static str, &'static str)> {
    ALLOCATOR_TUNING
        .into_iter()
        .filter(|(key, _)| !is_set(key))
        .collect()
}

/// Publish the SAME session identity and display coordinates to services
/// activated later by Dolphin, Brave, xdg-desktop-portal or `KWallet`.
/// No credential access and no global user-config mutation.
pub(super) fn activation_assignments(
    environment: &BTreeMap<String, String>,
    inherited: &BTreeMap<String, String>,
) -> Vec<String> {
    pub(super) const KEYS: &[&str] = &[
        "DISPLAY",
        "XAUTHORITY",
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_DESKTOP",
        "XDG_SESSION_TYPE",
        "XDG_DATA_DIRS",
        "XDG_CONFIG_DIRS",
        "XDG_MENU_PREFIX",
        "QT_QPA_PLATFORMTHEME",
        "GNOME_KEYRING_CONTROL",
        "GPG_AGENT_INFO",
        "SSH_AUTH_SOCK",
        "SSH_AGENT_PID",
        "WAYLAND_DISPLAY",
    ];
    KEYS.iter()
        .filter_map(|key| {
            // WAYLAND_DISPLAY is published only when this session's own children receive it.
            // An inherited value from an outer compositor is not this session's to publish.
            let value = if *key == "WAYLAND_DISPLAY" {
                environment.get(*key)
            } else {
                environment.get(*key).or_else(|| inherited.get(*key))
            };
            value
                .filter(|value| !value.is_empty())
                .map(|value| format!("{key}={value}"))
        })
        .collect()
}

pub(super) fn clear_kde_session_identity(environment: &mut BTreeMap<String, String>) {
    for key in KDE_SESSION_IDENTITY {
        environment.remove(key);
    }
}

pub(super) fn apply_session_environment(
    command: &mut Command,
    environment: &BTreeMap<String, String>,
) {
    command.envs(environment);
    for key in KDE_SESSION_IDENTITY {
        command.env_remove(key);
    }
}

/// Non-empty `KEY=VALUE` lines of `show-environment` output for the requested keys.
fn environment_values(keys: &[String], output: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for line in output.lines() {
        if let Some((key, value)) = line.split_once('=')
            && keys.iter().any(|requested| requested.as_str() == key)
            && !value.is_empty()
        {
            values.insert(key.to_owned(), value.to_owned());
        }
    }
    values
}

/// Per-user registry of live Flame sessions and the activation values each one published: one
/// `<pid>.env` file per session under `$XDG_RUNTIME_DIR/flamewm/activation`. Without it, a second
/// session of the same user silently overwrites the first one's activation environment, and the
/// first session to exit reverts values the other still relies on.
#[derive(Debug, Clone)]
pub(super) struct SessionRegistry {
    dir: PathBuf,
    pid: u32,
}

impl SessionRegistry {
    /// `None` without `XDG_RUNTIME_DIR`; the session then runs without cross-session bookkeeping.
    pub(super) fn from_runtime_dir() -> Option<Self> {
        let runtime = env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty())?;
        Some(Self {
            dir: PathBuf::from(runtime).join("flamewm").join("activation"),
            pid: std::process::id(),
        })
    }

    fn own_file(&self) -> PathBuf {
        self.dir.join(format!("{}.env", self.pid))
    }

    pub(super) fn publish(&self, assignments: &[String]) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let temporary = self.dir.join(format!("{}.tmp", self.pid));
        // The start time lets a later session tell this process from a later reuse of its pid.
        let mut text = proc_starttime(self.pid)
            .map(|ticks| format!("{STARTTIME_PREFIX}{ticks}\n"))
            .unwrap_or_default();
        for assignment in assignments {
            text.push_str(assignment);
            text.push('\n');
        }
        fs::write(&temporary, text)?;
        fs::rename(&temporary, self.own_file())
    }

    pub(super) fn withdraw(&self) {
        let _ = fs::remove_file(self.own_file());
    }

    /// Values published by other sessions that are still alive. When two live sessions claim the
    /// same key the newer one (higher pid) wins. Entries of dead sessions are removed.
    pub(super) fn other_claims(&self) -> BTreeMap<String, String> {
        self.other_claims_with(proc_alive, proc_starttime)
    }

    fn other_claims_with(
        &self,
        live: impl Fn(u32) -> bool,
        starttime: impl Fn(u32) -> Option<u64>,
    ) -> BTreeMap<String, String> {
        let (alive, _) = self.partition(live, starttime);
        let peers: Vec<(u32, String)> = alive
            .into_iter()
            .filter(|(pid, _)| *pid != self.pid)
            .collect();
        claims_of(&peers)
    }

    /// Start-of-session cleanup: removes the files of dead sessions and returns the `KEY=VALUE`
    /// assignments they published, minus any a live session still claims. Runs before the capture,
    /// so a crashed session's values are not recorded as this session's `previous`.
    pub(super) fn prune_dead(&self) -> Vec<String> {
        self.prune_dead_with(proc_alive, proc_starttime)
    }

    fn prune_dead_with(
        &self,
        live: impl Fn(u32) -> bool,
        starttime: impl Fn(u32) -> Option<u64>,
    ) -> Vec<String> {
        let (alive, dead) = self.partition(live, starttime);
        unclaimed_assignments(&alive, &dead)
    }

    /// Reads every registry file and splits them into (alive, dead) by the injected checks. Dead
    /// files are unlinked here.
    fn partition(
        &self,
        live: impl Fn(u32) -> bool,
        starttime: impl Fn(u32) -> Option<u64>,
    ) -> (Vec<(u32, String)>, Vec<(u32, String)>) {
        let mut alive = Vec::new();
        let mut dead = Vec::new();
        for (pid, path) in self.env_entries() {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            if entry_alive(pid, &text, &live, &starttime) {
                alive.push((pid, text));
            } else {
                let _ = fs::remove_file(&path);
                dead.push((pid, text));
            }
        }
        (alive, dead)
    }

    /// `<pid>.env` files of this registry directory, with the pid they belong to.
    fn env_entries(&self) -> Vec<(u32, PathBuf)> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("env") {
                    return None;
                }
                let pid = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .and_then(|stem| stem.parse::<u32>().ok())?;
                Some((pid, path))
            })
            .collect()
    }
}

const STARTTIME_PREFIX: &str = "#starttime=";

fn proc_alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

fn proc_starttime(pid: u32) -> Option<u64> {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat_starttime(&stat))
}

/// Field 22 (`starttime`, clock ticks since boot) of a `/proc/<pid>/stat` line. The command name is
/// in parentheses and may contain spaces or ')', so the fields are counted after the last ')'.
pub(super) fn stat_starttime(stat: &str) -> Option<u64> {
    let after_name = stat.get(stat.rfind(')')? + 1..)?;
    // The first field after the name is the state (field 3), so field 22 is index 19.
    after_name.split_whitespace().nth(19)?.parse().ok()
}

/// The `#starttime=<ticks>` header a registry file may start with. Files written before the header
/// existed have none.
fn recorded_starttime(text: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.strip_prefix(STARTTIME_PREFIX))
        .and_then(|ticks| ticks.trim().parse().ok())
}

/// Non-empty `KEY=VALUE` lines of a registry file. Comment lines such as the header are skipped.
fn assignment_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .filter(|line| {
            line.split_once('=')
                .is_some_and(|(_, value)| !value.is_empty())
        })
        .map(str::to_owned)
        .collect()
}

/// An entry is live when its pid exists and, if the file recorded a start time, the process still
/// has that start time. A file without one (written before the check) is judged by existence alone.
pub(super) fn entry_alive(
    pid: u32,
    text: &str,
    live: impl Fn(u32) -> bool,
    starttime: impl Fn(u32) -> Option<u64>,
) -> bool {
    live(pid) && recorded_starttime(text).is_none_or(|recorded| starttime(pid) == Some(recorded))
}

/// Per key, the value of the newest live session (highest pid) that claims it.
fn claims_of(peers: &[(u32, String)]) -> BTreeMap<String, String> {
    let mut claims: BTreeMap<String, (u32, String)> = BTreeMap::new();
    for (pid, text) in peers {
        for line in assignment_lines(text) {
            if let Some((key, value)) = line.split_once('=')
                && claims.get(key).is_none_or(|(owner, _)| owner < pid)
            {
                claims.insert(key.to_owned(), (*pid, value.to_owned()));
            }
        }
    }
    claims
        .into_iter()
        .map(|(key, (_, value))| (key, value))
        .collect()
}

/// Assignments published by dead sessions that no live session publishes too.
fn unclaimed_assignments(alive: &[(u32, String)], dead: &[(u32, String)]) -> Vec<String> {
    let claimed: Vec<String> = alive
        .iter()
        .flat_map(|(_, text)| assignment_lines(text))
        .collect();
    dead.iter()
        .flat_map(|(_, text)| assignment_lines(text))
        .filter(|assignment| !claimed.contains(assignment))
        .collect()
}

#[derive(Debug)]
pub(super) struct ActivationEnvironmentSnapshot {
    pub(super) keys: Vec<String>,
    pub(super) previous: Vec<String>,
    pub(super) restored: bool,
    /// Exactly the `KEY=VALUE` values this session published; the compare-and-swap baseline.
    pub(super) ours: BTreeMap<String, String>,
    pub(super) registry: Option<SessionRegistry>,
}

impl ActivationEnvironmentSnapshot {
    pub(super) fn from_show_environment(keys: Vec<String>, output: &str) -> Self {
        let values = environment_values(&keys, output);
        let previous = keys
            .iter()
            .filter_map(|key| values.get(key).map(|value| format!("{key}={value}")))
            .collect();
        Self {
            keys,
            previous,
            restored: false,
            ours: BTreeMap::new(),
            registry: None,
        }
    }

    fn withdraw(&self) {
        if let Some(registry) = &self.registry {
            registry.withdraw();
        }
    }

    pub(super) fn capture(keys: Vec<String>) -> Result<Self, String> {
        if !output_bounded(
            Command::new("busctl").arg("--version"),
            PRE_WM_COMMAND_LIMIT,
        )
        .is_ok_and(|output| output.status.success())
        {
            return Err("busctl unavailable".to_owned());
        }
        let output = output_bounded(
            Command::new("systemctl").args(["--user", "show-environment"]),
            PRE_WM_COMMAND_LIMIT,
        )
        .map_err(|_| "systemctl user environment unavailable".to_owned())?;
        if !output.status.success() {
            return Err(format!(
                "systemctl show-environment exited with {}",
                output.status
            ));
        }
        Ok(Self::from_show_environment(
            keys,
            &String::from_utf8_lossy(&output.stdout),
        ))
    }

    pub(super) fn busctl_arguments(&self) -> Vec<String> {
        let mut arguments = vec![
            "--user".to_owned(),
            "call".to_owned(),
            "org.freedesktop.systemd1".to_owned(),
            "/org/freedesktop/systemd1".to_owned(),
            "org.freedesktop.systemd1.Manager".to_owned(),
            "UnsetAndSetEnvironment".to_owned(),
            "as".to_owned(),
            self.keys.len().to_string(),
        ];
        arguments.extend(self.keys.iter().cloned());
        arguments.push("as".to_owned());
        arguments.push(self.previous.len().to_string());
        arguments.extend(self.previous.iter().cloned());
        arguments
    }

    pub(super) fn dbus_restore_assignments(&self) -> Vec<String> {
        self.keys
            .iter()
            .filter_map(|key| {
                let value = self.previous.iter().find_map(|assignment| {
                    let (name, value) = assignment.split_once('=')?;
                    (name == key.as_str() && !value.is_empty()).then_some(value)
                })?;
                Some(format!("{key}={value}"))
            })
            .collect()
    }

    pub(super) fn restore(&mut self) -> Result<(), String> {
        if self.restored {
            return Ok(());
        }
        let claims = self
            .registry
            .as_ref()
            .map(SessionRegistry::other_claims)
            .unwrap_or_default();
        match current_user_environment() {
            Ok(current) => {
                self.restore_owned_with(&current, &claims, run_bounded_activation_command)
            }
            Err(error) => {
                self.restored = true;
                self.withdraw();
                Err(format!(
                    "current activation values unreadable, nothing reverted: {error}"
                ))
            }
        }
    }

    /// Compare-and-swap restore. A key is reverted only while it still holds the value this session
    /// published; a value another session wrote since is theirs and stays. A key a live session
    /// still claims is handed to that session instead of the pre-session value.
    pub(super) fn restore_owned_with(
        &mut self,
        current_output: &str,
        claims: &BTreeMap<String, String>,
        run: impl FnMut(&str, &[String]) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.restored {
            return Ok(());
        }
        self.restored = true;
        self.withdraw();
        let current = environment_values(&self.keys, current_output);
        let mut owned = Self {
            keys: Vec::new(),
            previous: Vec::new(),
            restored: false,
            ours: BTreeMap::new(),
            registry: None,
        };
        for key in &self.keys {
            let published = self.ours.get(key);
            if published.is_none() || current.get(key) != published {
                eprintln!(
                    "{SESSION_LOG_PREFIX}: activation {key} changed by another session; not reverted"
                );
                continue;
            }
            owned.keys.push(key.clone());
            let target = claims.get(key).cloned().or_else(|| {
                self.previous.iter().find_map(|assignment| {
                    let (name, value) = assignment.split_once('=')?;
                    (name == key.as_str() && !value.is_empty()).then(|| value.to_owned())
                })
            });
            if let Some(value) = target {
                owned.previous.push(format!("{key}={value}"));
            }
        }
        if owned.keys.is_empty() {
            // Nothing to publish; mark the helper spent so its Drop does not re-run a restore.
            owned.restored = true;
            return Ok(());
        }
        owned.restore_with(run)
    }

    pub(super) fn restore_with(
        &mut self,
        mut run: impl FnMut(&str, &[String]) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.restored {
            return Ok(());
        }
        self.restored = true;
        // dbus-daemon has no unset API: restore only known non-empty values and never publish
        // empty keys. A key this session introduced and nobody claims therefore stays set on the
        // D-Bus side; systemd, via busctl below, gets the exact set/unset state.
        let dbus_assignments = self.dbus_restore_assignments();
        let dbus_result = run("dbus-update-activation-environment", &dbus_assignments);
        let systemd_arguments = self.busctl_arguments();
        let systemd_result = run("busctl", &systemd_arguments);
        match (dbus_result, systemd_result) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(dbus), Ok(())) => Err(format!("D-Bus restore failed: {dbus}")),
            (Ok(()), Err(systemd)) => Err(format!("systemd restore failed: {systemd}")),
            (Err(dbus), Err(systemd)) => Err(format!(
                "D-Bus restore failed: {dbus}; systemd restore failed: {systemd}"
            )),
        }
    }
}

pub(super) fn run_bounded_activation_command(
    program: &str,
    arguments: &[String],
) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(arguments)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| format!("{program} could not start"))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("exited with {status}")),
            Err(_) => {
                reap_after_kill(&mut child, KILL_REAP_LIMIT);
                return Err("child status unavailable".to_owned());
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let reaped = reap_after_kill(&mut child, KILL_REAP_LIMIT);
                return Err(if reaped {
                    "timed out after 5s".to_owned()
                } else {
                    "timed out after 5s; child abandoned after SIGKILL".to_owned()
                });
            }
        }
    }
}

/// Upper bound for every subprocess the session runs before the window manager exists. A wedged
/// X server or user bus must cost seconds, never the whole login: without these limits the
/// session sits before the WM with nothing on screen and no deadline anywhere.
pub(super) const PRE_WM_COMMAND_LIMIT: Duration = Duration::from_secs(5);

/// `Command::output` with a deadline. The child is killed at `limit` and the call returns a
/// `TimedOut` error. Output is drained on reader threads and collected for at most one extra
/// second after the child exits, because a daemonizing child (gnome-keyring-daemon) can keep the
/// pipes open; whatever was read by then is returned.
pub(super) fn output_bounded(command: &mut Command, limit: Duration) -> std::io::Result<Output> {
    // The single implementation lives in the shared startup-safety module, used by the session and
    // by the window manager binary alike.
    flamewm_wm_x11::startup_safety::output_bounded(command, limit)
}

impl Drop for ActivationEnvironmentSnapshot {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            eprintln!("{SESSION_LOG_PREFIX}: activation environment restore failed: {error}");
        }
    }
}

pub(super) fn combine_activation_restore_result(
    session_result: Result<(), String>,
    restore_result: Result<(), String>,
) -> Result<(), String> {
    match (session_result, restore_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(session), Ok(())) => Err(session),
        (Ok(()), Err(restore)) => Err(format!("activation environment restore failed: {restore}")),
        (Err(session), Err(restore)) => Err(format!(
            "{session}; activation environment restore failed: {restore}"
        )),
    }
}

pub(super) fn activation_assignment_keys(assignments: &[String]) -> Vec<String> {
    let mut keys = Vec::new();
    for assignment in assignments {
        if let Some((key, _)) = assignment.split_once('=')
            && !keys
                .iter()
                .any(|existing: &String| existing.as_str() == key)
        {
            keys.push(key.to_owned());
        }
    }
    keys
}

/// Current `systemctl --user show-environment` output, the baseline for compare-and-swap restore.
fn current_user_environment() -> Result<String, String> {
    let output = output_bounded(
        Command::new("systemctl").args(["--user", "show-environment"]),
        PRE_WM_COMMAND_LIMIT,
    )
    .map_err(|_| "systemctl user environment unavailable".to_owned())?;
    if !output.status.success() {
        return Err(format!(
            "systemctl show-environment exited with {}",
            output.status
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub(super) fn sync_activation_environment(
    environment: &BTreeMap<String, String>,
) -> Option<ActivationEnvironmentSnapshot> {
    let inherited = env::vars().collect::<BTreeMap<_, _>>();
    let assignments = activation_assignments(environment, &inherited);
    let keys = activation_assignment_keys(&assignments);
    // Dead sessions are pruned before the capture: a crashed session's values still sit in the user
    // manager and must not be recorded as this session's `previous`.
    let registry = SessionRegistry::from_runtime_dir();
    let dead = registry
        .as_ref()
        .map(SessionRegistry::prune_dead)
        .unwrap_or_default();
    let mut snapshot = match ActivationEnvironmentSnapshot::capture(keys) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            eprintln!(
                "{SESSION_LOG_PREFIX}: activation environment not synchronized: unable to snapshot user manager ({error})"
            );
            return None;
        }
    };
    snapshot
        .previous
        .retain(|assignment| !dead.contains(assignment));
    snapshot.ours = assignments
        .iter()
        .filter_map(|assignment| assignment.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    if let Some(registry) = &registry
        && let Err(error) = registry.publish(&assignments)
    {
        eprintln!("{SESSION_LOG_PREFIX}: session registry not written: {error}");
    }
    snapshot.registry = registry;
    let mut command = Command::new("dbus-update-activation-environment");
    command.arg("--systemd").args(assignments);
    match output_bounded(&mut command, PRE_WM_COMMAND_LIMIT).map(|output| output.status) {
        Ok(status) if status.success() => (),
        Ok(status) => {
            eprintln!(
                "{SESSION_LOG_PREFIX}: D-Bus activation environment not synchronized: {status}"
            );
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            eprintln!(
                "{SESSION_LOG_PREFIX}: dbus-update-activation-environment unavailable; portal session integration degraded"
            );
        }
        Err(error) => eprintln!("{SESSION_LOG_PREFIX}: activation environment: {error}"),
    }
    Some(snapshot)
}

/// Tells the supervising wrapper that the session is usable: the window manager passed its
/// readiness gate and the desktop and shell roles were started. The wrapper owns the deadline; this
/// only creates the file it was asked to (`FLAMEWM_SESSION_READY_FILE`). No variable, no file.
pub(super) fn write_ready_marker() {
    let Some(path) = std::env::var_os("FLAMEWM_SESSION_READY_FILE") else {
        return;
    };
    match std::fs::write(&path, format!("pid={}\n", std::process::id())) {
        Ok(()) => eprintln!("{SESSION_LOG_PREFIX}: ready marker written"),
        Err(error) => eprintln!("{SESSION_LOG_PREFIX}: ready marker not written: {error}"),
    }
}

#[cfg(test)]
mod competing_session_tests {
    use super::*;

    type Calls = Vec<(String, Vec<String>)>;

    /// Session A published DISPLAY=:1 over the pre-session DISPLAY=:0.
    fn session_a() -> ActivationEnvironmentSnapshot {
        let mut snapshot = ActivationEnvironmentSnapshot::from_show_environment(
            vec!["DISPLAY".to_owned()],
            "DISPLAY=:0\n",
        );
        snapshot.ours = BTreeMap::from([("DISPLAY".to_owned(), ":1".to_owned())]);
        snapshot
    }

    /// Session B synced afterwards: it captured A's :1 as its previous value and published :2.
    fn session_b() -> ActivationEnvironmentSnapshot {
        let mut snapshot = ActivationEnvironmentSnapshot::from_show_environment(
            vec!["DISPLAY".to_owned()],
            "DISPLAY=:1\n",
        );
        snapshot.ours = BTreeMap::from([("DISPLAY".to_owned(), ":2".to_owned())]);
        snapshot
    }

    fn restore_recording(
        snapshot: &mut ActivationEnvironmentSnapshot,
        current: &str,
        claims: &BTreeMap<String, String>,
    ) -> (Result<(), String>, Calls) {
        let mut calls: Calls = Vec::new();
        let result = snapshot.restore_owned_with(current, claims, |program, arguments| {
            calls.push((program.to_owned(), arguments.to_vec()));
            Ok(())
        });
        (result, calls)
    }

    #[test]
    fn exiting_older_session_does_not_revert_newer_session_value() {
        let mut a = session_a();
        let (result, calls) = restore_recording(&mut a, "DISPLAY=:2\n", &BTreeMap::new());
        assert_eq!(result, Ok(()));
        assert!(calls.is_empty(), "A must not touch B's DISPLAY: {calls:?}");
    }

    #[test]
    fn exiting_newer_session_hands_shared_key_to_live_older_session() {
        let mut b = session_b();
        let claims = BTreeMap::from([("DISPLAY".to_owned(), ":1".to_owned())]);
        let (result, calls) = restore_recording(&mut b, "DISPLAY=:2\n", &claims);
        assert_eq!(result, Ok(()));
        let busctl = calls
            .iter()
            .find(|(program, _)| program == "busctl")
            .map(|(_, arguments)| arguments.clone())
            .expect("busctl restore ran");
        assert!(busctl.contains(&"DISPLAY=:1".to_owned()), "{busctl:?}");
        assert!(!busctl.contains(&"DISPLAY=:0".to_owned()), "{busctl:?}");
    }

    #[test]
    fn last_session_restores_pre_session_value_when_nobody_claims_it() {
        let mut a = session_a();
        let (result, calls) = restore_recording(&mut a, "DISPLAY=:1\n", &BTreeMap::new());
        assert_eq!(result, Ok(()));
        let busctl = calls
            .iter()
            .find(|(program, _)| program == "busctl")
            .map(|(_, arguments)| arguments.clone())
            .expect("busctl restore ran");
        assert!(busctl.contains(&"DISPLAY=:0".to_owned()), "{busctl:?}");
    }

    #[test]
    fn wayland_display_is_published_only_when_the_session_owns_it() {
        let inherited = BTreeMap::from([("WAYLAND_DISPLAY".to_owned(), "wayland-0".to_owned())]);
        let without_session_value = BTreeMap::from([("DISPLAY".to_owned(), ":1".to_owned())]);
        assert!(
            !activation_assignments(&without_session_value, &inherited)
                .iter()
                .any(|assignment| assignment.starts_with("WAYLAND_DISPLAY="))
        );
        let owned = BTreeMap::from([("WAYLAND_DISPLAY".to_owned(), "wayland-1".to_owned())]);
        assert!(
            activation_assignments(&owned, &inherited)
                .contains(&"WAYLAND_DISPLAY=wayland-1".to_owned())
        );
    }

    #[test]
    fn registry_reports_live_peers_and_prunes_dead_ones() {
        let dir = env::temp_dir().join(format!("flamewm-activation-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let me = SessionRegistry {
            dir: dir.clone(),
            pid: std::process::id(),
        };
        // pid 1 is always alive on Linux; pid 4000000000 is beyond the kernel pid range.
        let peer = SessionRegistry {
            dir: dir.clone(),
            pid: 1,
        };
        me.publish(&["DISPLAY=:2".to_owned()])
            .expect("publish self");
        peer.publish(&["DISPLAY=:1".to_owned(), "XDG_SESSION_TYPE=x11".to_owned()])
            .expect("publish peer");
        fs::write(dir.join("4000000000.env"), "DISPLAY=:9\n").expect("dead entry");

        let claims = me.other_claims();
        assert_eq!(claims.get("DISPLAY").map(String::as_str), Some(":1"));
        assert_eq!(
            claims.get("XDG_SESSION_TYPE").map(String::as_str),
            Some("x11")
        );
        assert!(!dir.join("4000000000.env").exists());

        me.withdraw();
        assert!(!dir.join(format!("{}.env", std::process::id())).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// A `/proc/<pid>/stat` line with field 22 set to `start`; `name` goes inside the parentheses.
    fn stat_line(name: &str, start: u64) -> String {
        format!("42 ({name}) S 1 42 42 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {start} 1000")
    }

    #[test]
    fn stat_starttime_counts_fields_after_the_last_paren() {
        assert_eq!(stat_starttime(&stat_line("a b", 9999)), Some(9999));
        assert_eq!(stat_starttime(&stat_line("x) y", 12)), Some(12));
        assert_eq!(stat_starttime("42 (a) S 1"), None);
        assert_eq!(stat_starttime("42 a S 1 2 3"), None);
    }

    #[test]
    fn entry_without_recorded_start_time_is_judged_by_existence() {
        let legacy = "DISPLAY=:1\n";
        assert!(entry_alive(7, legacy, |_| true, |_| Some(1)));
        assert!(entry_alive(7, legacy, |_| true, |_| None));
        assert!(!entry_alive(7, legacy, |_| false, |_| Some(1)));
    }

    #[test]
    fn pid_reuse_with_a_different_start_time_is_dead() {
        let recorded = format!("{STARTTIME_PREFIX}500\nDISPLAY=:1\n");
        // The same pid, now started later: a different process reusing the number.
        assert!(!entry_alive(7, &recorded, |_| true, |_| Some(777)));
        assert!(entry_alive(7, &recorded, |_| true, |_| Some(500)));
        // Start time unreadable while the pid exists: not provably the same session.
        assert!(!entry_alive(7, &recorded, |_| true, |_| None));
        assert!(!entry_alive(7, &recorded, |_| false, |_| Some(500)));
    }

    #[test]
    fn claims_skip_header_and_newer_pid_wins() {
        let peers = vec![
            (5, format!("{STARTTIME_PREFIX}100\nDISPLAY=:1\n")),
            (9, "DISPLAY=:2\nXDG_SESSION_TYPE=x11\n".to_owned()),
        ];
        let claims = claims_of(&peers);
        assert_eq!(claims.get("DISPLAY").map(String::as_str), Some(":2"));
        assert_eq!(
            claims.get("XDG_SESSION_TYPE").map(String::as_str),
            Some("x11")
        );
        assert!(!claims.keys().any(|key| key.starts_with('#')));
    }

    #[test]
    fn dead_values_are_pruned_unless_a_live_session_claims_them() {
        let dead = vec![(
            4_000_000_000,
            "DISPLAY=:1\nWAYLAND_DISPLAY=wayland-1\n".to_owned(),
        )];
        let alive = vec![(9, "DISPLAY=:1\n".to_owned())];
        assert_eq!(
            unclaimed_assignments(&alive, &dead),
            vec!["WAYLAND_DISPLAY=wayland-1".to_owned()]
        );
    }

    #[test]
    fn crashed_session_value_is_not_restored_as_previous() {
        // The user manager still holds the dead session's DISPLAY=:1 when this session starts.
        let dead = vec!["DISPLAY=:1".to_owned()];
        let mut snapshot = ActivationEnvironmentSnapshot::from_show_environment(
            vec!["DISPLAY".to_owned()],
            "DISPLAY=:1\n",
        );
        snapshot
            .previous
            .retain(|assignment| !dead.contains(assignment));
        snapshot.ours = BTreeMap::from([("DISPLAY".to_owned(), ":2".to_owned())]);
        assert!(snapshot.previous.is_empty());
        let (result, calls) = restore_recording(&mut snapshot, "DISPLAY=:2\n", &BTreeMap::new());
        assert_eq!(result, Ok(()));
        let busctl = calls
            .iter()
            .find(|(program, _)| program == "busctl")
            .map(|(_, arguments)| arguments.clone())
            .expect("busctl restore ran");
        assert!(!busctl.contains(&"DISPLAY=:1".to_owned()), "{busctl:?}");
    }
}
