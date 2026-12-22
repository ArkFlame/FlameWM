//! Terminal resolution: one owner for which terminal emulator `FlameWM` runs.
//!
//! Order: settings override (`defaultTerminal`) when it is available, then
//! `flamewm-terminal` on PATH or next to the running binaries, then `$TERMINAL`,
//! then the Debian/common fallbacks. Fallbacks are used only when `FlameWM` Terminal
//! is missing.

use flamewm_api::{ErrorCode, FlameError, FlameResult};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

pub const FLAMEWM_TERMINAL: &str = "flamewm-terminal";

/// Tried in order only after the settings override and `FlameWM` Terminal are unavailable.
pub const FALLBACK_TERMINALS: &[&str] = &[
    "x-terminal-emulator",
    "xdg-terminal-exec",
    "konsole",
    "kitty",
    "alacritty",
    "gnome-terminal",
    "xterm",
];

/// Settings override (`defaultTerminal`), installed by the settings owner through
/// [`set_configured_terminal`]. Empty means no override.
static CONFIGURED: Mutex<String> = Mutex::new(String::new());

/// Install the `defaultTerminal` settings value. Empty selects `FlameWM` Terminal.
pub fn set_configured_terminal(value: &str) {
    {
        let mut configured = CONFIGURED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        value.trim().clone_into(&mut configured);
    }
    // A settings change must take effect on the next menu or event, not after a PATH change.
    terminal_cache().invalidate();
}

fn configured_terminal() -> String {
    CONFIGURED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Pure resolution. `available` answers whether a program name or absolute path can run.
#[must_use]
pub fn resolve_terminal_with(
    configured: &str,
    terminal_env: Option<&str>,
    available: impl Fn(&str) -> bool,
) -> Option<String> {
    let configured = configured.trim();
    if !configured.is_empty() && available(configured) {
        return Some(configured.to_owned());
    }
    if available(FLAMEWM_TERMINAL) {
        return Some(FLAMEWM_TERMINAL.to_owned());
    }
    let env = terminal_env
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(env) = env.filter(|value| available(value)) {
        return Some(env.to_owned());
    }
    FALLBACK_TERMINALS
        .iter()
        .find(|name| available(name))
        .map(|name| (*name).to_owned())
}

/// Whether `program` (a name searched in `path_var` and `exe_dir`, or an absolute
/// path) names an executable regular file.
#[must_use]
pub fn program_available(program: &str, path_var: Option<&OsStr>, exe_dir: Option<&Path>) -> bool {
    program_path(program, path_var, exe_dir).is_some()
}

fn program_path(
    program: &str,
    path_var: Option<&OsStr>,
    exe_dir: Option<&Path>,
) -> Option<PathBuf> {
    if program.is_empty() {
        return None;
    }
    if program.starts_with('/') {
        let path = PathBuf::from(program);
        return is_executable_file(&path).then_some(path);
    }
    if program.contains('/') {
        return None;
    }
    if let Some(dir) = exe_dir {
        let path = dir.join(program);
        if is_executable_file(&path) {
            return Some(path);
        }
    }
    path_var.and_then(|paths| {
        std::env::split_paths(paths)
            .map(|dir| dir.join(program))
            .find(|path| is_executable_file(path))
    })
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// A candidate's own metadata: directory stamps alone cannot see `chmod +x/-x` or an
/// in-place replacement of an existing terminal binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
    mode: u32,
    ctime: i64,
    ctime_nsec: i64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
        mode: meta.permissions().mode(),
        ctime: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
    })
}

fn current_exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
}

/// Cheap inputs that identify a resolution. The raw PATH string replaces a per-directory
/// sweep: a hit allocates only these small owned values, not a PATH mtime vector.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TerminalKey {
    configured: String,
    terminal_env: Option<String>,
    path_var: Option<OsString>,
    exe_dir: Option<PathBuf>,
}

/// How often an unchanged key re-stats PATH directories to notice installs and removals.
/// Unit tests use an hour-long TTL and force expiry explicitly instead of sleeping.
#[cfg(not(test))]
const PATH_STAMP_TTL: Duration = Duration::from_secs(2);
#[cfg(test)]
const PATH_STAMP_TTL: Duration = Duration::from_secs(3600);

#[derive(Debug, Default)]
struct CachedTerminal {
    key: Option<TerminalKey>,
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
    candidate: Option<FileStamp>,
    checked: Option<Instant>,
    resolved: Option<String>,
    /// Only the test seam sets this; keeping the field unconditional avoids attributes on
    /// expressions, which are unstable on the supported compiler.
    forced_stale: bool,
}

impl CachedTerminal {
    fn invalidate(&mut self) {
        self.key = None;
        self.stamps.clear();
        self.candidate = None;
        self.checked = None;
        self.resolved = None;
        self.forced_stale = false;
    }

    #[cfg(test)]
    fn force_stale(&mut self) {
        self.checked = None;
    }
}

static TERMINAL_CACHE: Mutex<CachedTerminal> = Mutex::new(CachedTerminal {
    key: None,
    stamps: Vec::new(),
    candidate: None,
    checked: None,
    resolved: None,
    forced_stale: false,
});

fn terminal_cache() -> std::sync::MutexGuard<'static, CachedTerminal> {
    TERMINAL_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
static RESOLVE_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
fn reset_terminal_cache() {
    terminal_cache().invalidate();
    RESOLVE_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
fn note_resolution() {
    RESOLVE_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(not(test))]
fn note_resolution() {}

fn path_stamps(
    configured: &str,
    terminal_env: Option<&str>,
    path_var: Option<&OsStr>,
    exe_dir: Option<&Path>,
) -> Vec<(PathBuf, Option<SystemTime>)> {
    let stamp = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    };
    // An absolute defaultTerminal or $TERMINAL is resolved outside PATH; its parent
    // directory must be watched too, or installing/removing it would go unnoticed.
    let absolute_parent = |value: &str| {
        let path = Path::new(value);
        path.starts_with("/")
            .then(|| path.parent().map(Path::to_path_buf))
            .flatten()
    };
    let mut dirs: Vec<PathBuf> = path_var
        .into_iter()
        .flat_map(|value| std::env::split_paths(value))
        .chain(exe_dir.map(Path::to_path_buf))
        .chain(absolute_parent(configured))
        .chain(terminal_env.and_then(absolute_parent))
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs.into_iter()
        .map(|dir| {
            let modified = stamp(&dir);
            (dir, modified)
        })
        .collect()
}

/// Borrowed comparison: a hit allocates nothing for the key, not even an `OsString`.
fn key_matches(
    cached: &TerminalKey,
    configured: &str,
    terminal_env: Option<&str>,
    path_var: Option<&OsStr>,
    exe_dir: Option<&Path>,
) -> bool {
    cached.configured == configured
        && cached.terminal_env.as_deref() == terminal_env
        && cached.path_var.as_deref() == path_var
        && cached.exe_dir.as_deref() == exe_dir
}

fn cached_resolve_terminal(
    configured: &str,
    terminal_env: Option<&str>,
    path_var: Option<&OsStr>,
    exe_dir: Option<&Path>,
) -> Option<String> {
    let guard = terminal_cache();
    let forced = guard.forced_stale;
    let suspect = match guard.key.as_ref() {
        Some(cached_key)
            if key_matches(cached_key, configured, terminal_env, path_var, exe_dir) =>
        {
            forced
                || guard
                    .checked
                    .is_none_or(|at| at.elapsed() >= PATH_STAMP_TTL)
        }
        _ => true,
    };
    if !suspect {
        return guard.resolved.clone();
    }
    // The last resolved binary's own metadata catches chmod and in-place replacement,
    // which a parent-directory mtime cannot see.
    let candidate = guard
        .resolved
        .as_deref()
        .and_then(|program| program_path(program, path_var, exe_dir))
        .and_then(|path| file_stamp(&path));
    drop(guard);
    let stamps = path_stamps(configured, terminal_env, path_var, exe_dir);
    {
        // With no resolved candidate there is no file stamp to trust; chmod +x or an install
        // after an earlier miss must re-resolve instead of returning the cached None.
        let mut guard = terminal_cache();
        if !forced
            && guard.resolved.is_some()
            && guard.key.as_ref().is_some_and(|cached_key| {
                key_matches(cached_key, configured, terminal_env, path_var, exe_dir)
            })
            && guard.stamps == stamps
            && guard.candidate == candidate
        {
            guard.checked = Some(Instant::now());
            return guard.resolved.clone();
        }
    }
    note_resolution();
    let resolved = resolve_terminal_with(configured, terminal_env, |program| {
        program_available(program, path_var, exe_dir)
    });
    let candidate = resolved
        .as_deref()
        .and_then(|program| program_path(program, path_var, exe_dir))
        .and_then(|path| file_stamp(&path));
    let mut guard = terminal_cache();
    guard.key = Some(TerminalKey {
        configured: configured.to_owned(),
        terminal_env: terminal_env.map(str::to_owned),
        path_var: path_var.map(OsStr::to_os_string),
        exe_dir: exe_dir.map(Path::to_path_buf),
    });
    guard.stamps = stamps;
    guard.candidate = candidate;
    guard.checked = Some(Instant::now());
    guard.resolved.clone_from(&resolved);
    guard.forced_stale = false;
    resolved
}

/// Resolve the terminal for this process from the settings override, PATH, the
/// running binaries' directory and `$TERMINAL`, cached until one of those changes.
#[must_use]
pub fn resolve_terminal() -> Option<String> {
    let configured = configured_terminal();
    let path_var = std::env::var_os("PATH");
    let terminal_env = std::env::var("TERMINAL").ok();
    let exe_dir = current_exe_dir();
    cached_resolve_terminal(
        &configured,
        terminal_env.as_deref(),
        path_var.as_deref(),
        exe_dir.as_deref(),
    )
}

/// Terminal program name for "Open Terminal" style callers. Falls back to the
/// `FlameWM` Terminal name so a missing install produces a clear spawn error.
#[must_use]
pub fn terminal_program() -> String {
    resolve_terminal().unwrap_or_else(|| FLAMEWM_TERMINAL.to_owned())
}

/// Argv that runs `command` inside `terminal`. The execute flag depends on the
/// emulator: `kitty` and `xdg-terminal-exec` take the command directly, `gnome-terminal`
/// takes `--`, and the others take `-e`. Only `FlameWM` Terminal receives `cwd`.
#[must_use]
pub fn terminal_command(terminal: &str, command: &[String], cwd: Option<&Path>) -> Vec<OsString> {
    let base = Path::new(terminal)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(terminal);
    let mut argv = vec![OsString::from(terminal)];
    if base == FLAMEWM_TERMINAL
        && let Some(dir) = cwd
    {
        argv.push(OsString::from("--working-directory"));
        // Keep the directory as OsString: a lossy UTF-8 copy would point at a different path.
        argv.push(dir.as_os_str().to_owned());
    }
    match base {
        "kitty" | "xdg-terminal-exec" => {}
        "gnome-terminal" => argv.push(OsString::from("--")),
        _ => argv.push(OsString::from("-e")),
    }
    argv.extend(command.iter().map(OsString::from));
    argv
}

/// Wrap a `Terminal=true` desktop entry's argv so it runs inside the resolved terminal.
pub fn wrap_terminal_entry(command: &[String]) -> FlameResult<Vec<String>> {
    let terminal = resolve_terminal().ok_or_else(|| {
        FlameError::new(
            ErrorCode::NotFound,
            format!("no terminal emulator found; install {FLAMEWM_TERMINAL}"),
        )
    })?;
    // No cwd here, and the terminal and command are already `String`s, so this only fails on a malformed program name.
    terminal_command(&terminal, command, None)
        .into_iter()
        .map(|arg| {
            arg.into_string().map_err(|_| {
                FlameError::new(ErrorCode::InvalidArgument, "terminal argv is not UTF-8")
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn only(names: &'static [&'static str]) -> impl Fn(&str) -> bool {
        move |program| names.contains(&program)
    }

    #[test]
    fn flamewm_terminal_beats_env_and_fallbacks() {
        let available = only(&["konsole", "flamewm-terminal", "x-terminal-emulator"]);
        assert_eq!(
            resolve_terminal_with("", Some("konsole"), available).as_deref(),
            Some("flamewm-terminal")
        );
    }

    #[test]
    fn settings_override_wins_when_available() {
        let available = only(&["kitty", "flamewm-terminal"]);
        assert_eq!(
            resolve_terminal_with(" kitty ", None, available).as_deref(),
            Some("kitty")
        );
    }

    #[test]
    fn missing_override_falls_back_to_flamewm_terminal() {
        let available = only(&["flamewm-terminal", "konsole"]);
        assert_eq!(
            resolve_terminal_with("alacritty", None, available).as_deref(),
            Some("flamewm-terminal")
        );
    }

    #[test]
    fn others_are_used_only_when_flamewm_terminal_is_missing() {
        let available = only(&["konsole", "x-terminal-emulator"]);
        assert_eq!(
            resolve_terminal_with("", None, available).as_deref(),
            Some("x-terminal-emulator")
        );
        let env_only = only(&["foot", "konsole"]);
        assert_eq!(
            resolve_terminal_with("", Some("foot"), env_only).as_deref(),
            Some("foot")
        );
        assert_eq!(resolve_terminal_with("", None, only(&[])), None);
    }

    #[test]
    fn terminal_command_flags_per_emulator() {
        let cmd = vec!["htop".to_owned(), "-d".to_owned(), "5".to_owned()];
        let cwd = Path::new("/home/u/work");
        let utf8 = |argv: Vec<OsString>| -> Vec<String> {
            argv.into_iter()
                .map(|arg| arg.into_string().expect("utf-8 argv"))
                .collect()
        };
        assert_eq!(
            utf8(terminal_command("/opt/flamewm-terminal", &cmd, Some(cwd))),
            [
                "/opt/flamewm-terminal",
                "--working-directory",
                "/home/u/work",
                "-e",
                "htop",
                "-d",
                "5"
            ]
        );
        assert_eq!(
            utf8(terminal_command("gnome-terminal", &cmd, None)),
            ["gnome-terminal", "--", "htop", "-d", "5"]
        );
        assert_eq!(
            utf8(terminal_command("kitty", &cmd, None)),
            ["kitty", "htop", "-d", "5"]
        );
        assert_eq!(
            utf8(terminal_command("xterm", &cmd, Some(cwd))),
            ["xterm", "-e", "htop", "-d", "5"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn flamewm_terminal_keeps_non_utf8_working_directory_bytes() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};

        let dir = PathBuf::from(OsString::from_vec(b"/home/u/caf\xe9".to_vec()));
        let argv = terminal_command(FLAMEWM_TERMINAL, &[], Some(&dir));
        assert_eq!(argv[2].as_bytes(), b"/home/u/caf\xe9");
    }

    fn write_script(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, "#!/bin/sh\n").expect("write");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    #[test]
    fn program_available_uses_fake_path_and_exe_dir() {
        let root = std::env::temp_dir().join(format!("flamewm-term-test-{}", std::process::id()));
        let bin = root.join("bin");
        let exe = root.join("exe");
        std::fs::create_dir_all(&bin).expect("bin dir");
        std::fs::create_dir_all(&exe).expect("exe dir");
        let on_path = bin.join("fake-term");
        write_script(&on_path);
        let beside = exe.join(FLAMEWM_TERMINAL);
        write_script(&beside);
        let not_exec = bin.join("plain");
        std::fs::write(&not_exec, "x").expect("write");
        let path_var = std::env::join_paths([&bin]).expect("path");
        assert!(program_available("fake-term", Some(&path_var), None));
        assert!(!program_available(
            "missing-term",
            Some(&path_var),
            Some(&exe)
        ));
        assert!(!program_available("plain", Some(&path_var), None));
        assert!(program_available(FLAMEWM_TERMINAL, None, Some(&exe)));
        assert!(!program_available(FLAMEWM_TERMINAL, Some(&path_var), None));
        assert!(!program_available("bin/fake-term", Some(&path_var), None));
        assert!(program_available(
            on_path.to_str().expect("utf8"),
            None,
            None
        ));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    static CACHE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static NEXT_DIR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn cache_temp_dir() -> PathBuf {
        let id = NEXT_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("flamewm-term-cache-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("temp dir");
        path
    }

    fn calls() -> usize {
        RESOLVE_CALLS.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[test]
    fn cached_terminal_reuses_resolution_until_path_changes() {
        let _guard = CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_terminal_cache();
        let root = cache_temp_dir();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        write_script(&bin.join(FLAMEWM_TERMINAL));
        let path = std::env::join_paths([&bin]).expect("path");
        let first = cached_resolve_terminal("", None, Some(&path), None);
        assert_eq!(first.as_deref(), Some(FLAMEWM_TERMINAL));
        assert_eq!(calls(), 1);
        let second = cached_resolve_terminal("", None, Some(&path), None);
        assert_eq!(second, first);
        assert_eq!(calls(), 1, "unchanged PATH and settings must not resweep");
        std::fs::remove_file(bin.join(FLAMEWM_TERMINAL)).expect("remove");
        let dir = std::fs::File::open(&bin).expect("open PATH dir");
        dir.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .expect("new PATH dir mtime");
        let before_check = cached_resolve_terminal("", None, Some(&path), None);
        assert_eq!(
            before_check, first,
            "unchanged key reuses the cached resolution"
        );
        assert_eq!(
            calls(),
            1,
            "no PATH stats or candidate sweep on a plain hit"
        );
        terminal_cache().force_stale();
        let after_removal = cached_resolve_terminal("", None, Some(&path), None);
        assert_eq!(after_removal, None);
        assert_eq!(
            calls(),
            2,
            "a changed PATH dir mtime forces re-resolution at the TTL check"
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn configured_terminal_change_and_explicit_invalidate_bypass_cache() {
        let _guard = CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_terminal_cache();
        let root = cache_temp_dir();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        // Both candidates exist before the baseline: the later key changes are caused by
        // inputs alone, not by installing a new terminal mid-test.
        write_script(&bin.join("kitty"));
        write_script(&bin.join("alacritty"));
        let path = std::env::join_paths([&bin]).expect("path");
        let first = cached_resolve_terminal("kitty", None, Some(&path), None);
        assert_eq!(first.as_deref(), Some("kitty"));
        assert_eq!(calls(), 1);
        assert_eq!(
            cached_resolve_terminal("kitty", None, Some(&path), None),
            first
        );
        assert_eq!(
            calls(),
            1,
            "unchanged inputs must reuse the cached resolution"
        );
        let dir = std::fs::File::open(&bin).expect("open PATH dir");
        dir.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .expect("new PATH dir mtime");
        let before_check = cached_resolve_terminal("kitty", None, Some(&path), None);
        assert_eq!(before_check, first);
        assert_eq!(calls(), 1, "unchanged raw PATH skips the mtime sweep");
        terminal_cache().force_stale();
        let after_mtime = cached_resolve_terminal("kitty", None, Some(&path), None);
        assert_eq!(
            after_mtime, first,
            "kitty is still available after the mtime change"
        );
        assert_eq!(
            calls(),
            2,
            "PATH dir mtime change is detected at the TTL check"
        );
        let changed = cached_resolve_terminal("alacritty", None, Some(&path), None);
        assert_eq!(changed.as_deref(), Some("alacritty"));
        assert_eq!(
            calls(),
            3,
            "existing override change resolves from the cheap key alone"
        );
        let fallback = cached_resolve_terminal("missing", None, Some(&path), None);
        assert_eq!(
            fallback.as_deref(),
            Some("kitty"),
            "unavailable override falls back to the existing terminal list"
        );
        assert_eq!(calls(), 4);
        terminal_cache().invalidate();
        let restored = cached_resolve_terminal("kitty", None, Some(&path), None);
        assert_eq!(restored, first);
        assert_eq!(calls(), 5, "invalidate forces one fresh resolution");
        assert_eq!(
            cached_resolve_terminal("kitty", None, Some(&path), None),
            first
        );
        assert_eq!(calls(), 5, "reuse after explicit invalidation");
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn chmod_on_resolved_candidate_forces_re_resolution() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_terminal_cache();
        let root = cache_temp_dir();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let terminal = bin.join(FLAMEWM_TERMINAL);
        write_script(&terminal);
        let path = std::env::join_paths([&bin]).expect("path");
        let first = cached_resolve_terminal("", None, Some(&path), None);
        assert_eq!(first.as_deref(), Some(FLAMEWM_TERMINAL));
        assert_eq!(calls(), 1);

        std::fs::set_permissions(&terminal, std::fs::Permissions::from_mode(0o644))
            .expect("chmod -x");
        terminal_cache().force_stale();
        let after_chmod = cached_resolve_terminal("", None, Some(&path), None);
        assert_eq!(after_chmod, None, "execute bit change must not stay cached");
        assert_eq!(calls(), 2);

        std::fs::set_permissions(&terminal, std::fs::Permissions::from_mode(0o755))
            .expect("chmod +x");
        terminal_cache().force_stale();
        let restored = cached_resolve_terminal("", None, Some(&path), None);
        assert_eq!(restored, first);
        assert_eq!(calls(), 3);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn absolute_override_install_detected_via_parent_stamp() {
        let _guard = CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_terminal_cache();
        let root = cache_temp_dir();
        let bin = root.join("bin");
        let outside = root.join("outside-path");
        std::fs::create_dir_all(&bin).expect("bin dir");
        std::fs::create_dir_all(&outside).expect("outside dir");
        let absolute = outside.join("my-term");
        let absolute_text = absolute.to_string_lossy().into_owned();
        let path = std::env::join_paths([&bin]).expect("path");
        let first = cached_resolve_terminal(&absolute_text, None, Some(&path), None);
        assert_eq!(first, None, "absolute override is not installed yet");
        assert_eq!(calls(), 1);

        write_script(&absolute);
        terminal_cache().force_stale();
        let installed = cached_resolve_terminal(&absolute_text, None, Some(&path), None);
        assert_eq!(installed.as_deref(), Some(absolute_text.as_str()));
        assert_eq!(
            calls(),
            2,
            "parent of the absolute override must be stamped"
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
