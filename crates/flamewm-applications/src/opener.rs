use super::*;

/// KDE's own KIO opener gives Dolphin/Kate users their existing defaults and
/// Open With chooser; XDG remains the universal fallback.
#[must_use]
pub fn preferred_file_opener(
    available: impl Fn(&str) -> bool,
) -> (&'static str, &'static [&'static str]) {
    if available("kde-open6") {
        return ("kde-open6", &[]);
    }
    if available("kde-open5") {
        return ("kde-open5", &[]);
    }
    if available("kioclient6") {
        return ("kioclient6", &["exec"]);
    }
    if available("kioclient5") {
        return ("kioclient5", &["exec"]);
    }
    ("xdg-open", &[])
}

/// True when `name` is an executable regular file on `PATH`.
fn path_has_executable(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| flamewm_api::paths::is_executable_file(&dir.join(name)))
}

/// The opener is chosen from `PATH` once per session: the binaries do not appear mid-session,
/// and every open used to stat up to four `PATH` entries per candidate.
pub(super) fn file_opener() -> (&'static str, &'static [&'static str]) {
    static OPENER: std::sync::OnceLock<(&'static str, &'static [&'static str])> =
        std::sync::OnceLock::new();
    *OPENER.get_or_init(|| preferred_file_opener(path_has_executable))
}

/// MIME type per [`mime_cache_key`]. `xdg-mime query filetype` is a process spawn, and a
/// repeat open of the same kind of file should not pay it again. Cleared when full, as
/// settings-core's `MIME_CACHE` is, because names without an extension add a key each.
pub(super) static MIME_BY_EXTENSION: std::sync::Mutex<
    Option<std::collections::BTreeMap<String, String>>,
> = std::sync::Mutex::new(None);
/// Entries kept in [`MIME_BY_EXTENSION`] before the whole map is dropped.
const MIME_BY_EXTENSION_LIMIT: usize = 128;

/// Cache key for `target`: the lowercase last extension of its file name, so `scan.0001.jpg`
/// and `scan.0002.jpg` share `jpg`. The key is the two-part `tar.<ext>` only when the part
/// before the extension is `tar`, so `a.tar.gz` keys as `tar.gz` and not as `gz` (a different
/// MIME type). A name without an extension, such as `Makefile`, or a hidden name such as
/// `.bashrc` or `.tar.gz`, keys as the whole name behind a `/`. A `/` occurs in no file name,
/// so the two forms never collide.
pub(super) fn mime_cache_key(target: &std::ffi::OsStr) -> String {
    let name = Path::new(target).file_name().unwrap_or_default();
    // A leading dot marks a hidden name, not an extension, so `.bashrc` and `.tar.gz` keep
    // their whole name.
    let visible = name.to_str().filter(|text| !text.starts_with('.'));
    if let Some((stem, extension)) = visible.and_then(|text| text.rsplit_once('.')) {
        let extension = extension.to_ascii_lowercase();
        let before = stem.rsplit_once('.').map_or(stem, |(_, part)| part);
        if before.eq_ignore_ascii_case("tar") {
            return format!("tar.{extension}");
        }
        return extension;
    }
    format!("/{}", name.to_string_lossy())
}

/// How long a failed `xdg-mime query filetype` is remembered before it is queried again.
const MIME_FAILURE_TTL: std::time::Duration = std::time::Duration::from_secs(5);
/// Extension (empty for none) to the time its MIME query last failed. Failures are not cached in
/// `MIME_BY_EXTENSION`, so without this every open of such a file would re-run the blocking query.
static MIME_FAILURES: std::sync::Mutex<std::collections::BTreeMap<String, std::time::Instant>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// True when the MIME query for `key` failed within `MIME_FAILURE_TTL` of `now`.
fn mime_query_recently_failed(key: &str, now: std::time::Instant) -> bool {
    let Ok(mut failures) = MIME_FAILURES.lock() else {
        return false;
    };
    match failures.get(key) {
        Some(at) if now.saturating_duration_since(*at) < MIME_FAILURE_TTL => true,
        Some(_) => {
            failures.remove(key);
            false
        }
        None => false,
    }
}

fn record_mime_failure(key: String, now: std::time::Instant) {
    if let Ok(mut failures) = MIME_FAILURES.lock() {
        failures.retain(|_, at| now.saturating_duration_since(*at) < MIME_FAILURE_TTL);
        failures.insert(key, now);
    }
}

/// Window in which an identical `open_target` request is treated as a repeat.
pub(super) const REPEAT_OPEN_WINDOW: std::time::Duration = std::time::Duration::from_millis(1000);
/// Most recent `open_target` request, for the repeat guard.
pub(super) static LAST_OPEN: std::sync::Mutex<Option<(std::ffi::OsString, std::time::Instant)>> =
    std::sync::Mutex::new(None);

/// True when `target` equals the previous request and arrived within the window.
pub(super) fn is_repeat_open(
    last: Option<(&std::ffi::OsStr, std::time::Instant)>,
    target: &std::ffi::OsStr,
    now: std::time::Instant,
) -> bool {
    last.is_some_and(|(previous, at)| {
        previous == target && now.saturating_duration_since(at) < REPEAT_OPEN_WINDOW
    })
}

/// Launch a file/URI with the available desktop association provider. The
/// target is one argv entry (paths with whitespace and non-UTF8 bytes are safe).
/// Child processes are reaped by the application's existing canonical launcher.
/// An identical target repeated inside `REPEAT_OPEN_WINDOW` is dropped, so a
/// handler that re-enters the opener cannot storm the session with spawns.
pub fn open_target(target: &std::ffi::OsStr) -> FlameResult<()> {
    let now = std::time::Instant::now();
    {
        let mut last = LAST_OPEN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if is_repeat_open(
            last.as_ref().map(|(t, at)| (t.as_os_str(), *at)),
            target,
            now,
        ) {
            return Ok(());
        }
        *last = Some((target.to_os_string(), now));
    }
    // Folders are FlameWM's own decision (explorer or the user's chosen entry),
    // never a KDE/XDG opener call: those ignore nested mimeapps and open Dolphin.
    let folder = Path::new(target);
    if folder.is_dir() {
        return directory_open::open_directory(folder);
    }
    let (program, prefix) = file_opener();
    let mut command = Command::new(program);
    // A relative name starting with `-` would be read by the handler as an option.
    let arg = if target.as_encoded_bytes().first() == Some(&b'-') {
        Path::new(".").join(target).into_os_string()
    } else {
        target.to_os_string()
    };
    command.args(prefix).arg(arg);
    // The desktop provider still resolves and opens the target. MIME metadata
    // only labels our startup sequence; it never replaces the user's handler.
    let (name, icon, wm_class) = startup_identity_for_target(target)
        .unwrap_or_else(|| ("Opening file".into(), "document-open".into(), String::new()));
    // A handler that rejects the file exits at once; the user is told which file could not open.
    let subject = Path::new(target)
        .file_name()
        .unwrap_or(target)
        .to_string_lossy()
        .into_owned();
    spawn_with_startup_reporting(
        &mut command,
        &name,
        &icon,
        &wm_class,
        true,
        false,
        Some(subject.as_str()),
    )
}

/// Longest wait for `xdg-mime query filetype` on a cache miss. The scout measured 117-187 ms per
/// run; the old 30 ms budget always expired, so no handler label was ever found.
const MIME_QUERY_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);

pub(super) fn short_command_output(
    program: &str,
    args: &[&std::ffi::OsStr],
    budget: std::time::Duration,
) -> Option<String> {
    use std::process::Stdio;
    let mut child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Taken while the child is unreaped. The pidfd wakes the probe the moment the child exits; the
    // widening pause only bounds each wait when the kernel gives no pidfd.
    let pidfd = flamewm_api::child_wait::pidfd(&child);
    let deadline = std::time::Instant::now() + budget;
    let mut pause = std::time::Duration::from_millis(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) => {
                let now = std::time::Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                flamewm_api::child_wait::park(pidfd.as_ref(), pause.min(deadline - now));
                pause = (pause * 2).min(std::time::Duration::from_millis(8));
            }
            // A failed poll must not leave the probe running and unreaped; same cleanup as the deadline.
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    std::str::from_utf8(&output.stdout)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// A default changed by another process must be seen without restarting the session.
const DEFAULT_TTL: std::time::Duration = std::time::Duration::from_secs(5);
/// Rows kept in [`DEFAULTS`]. Keys include `x-scheme-handler/<scheme>` taken from opened URIs,
/// so the map cannot be left to grow with every distinct scheme a session opens.
const DEFAULTS_LIMIT: usize = 128;
type DefaultHandlers = std::collections::BTreeMap<String, (Option<String>, std::time::Instant)>;
/// MIME type to its default desktop id, and when `xdg-mime` was asked. Bounded by
/// [`remember_default`].
static DEFAULTS: std::sync::Mutex<Option<DefaultHandlers>> = std::sync::Mutex::new(None);

/// Records the default for `mime` queried at `now`. Expired rows are dropped first; a map still at
/// [`DEFAULTS_LIMIT`] is then cleared, the same policy as [`MIME_BY_EXTENSION`].
fn remember_default(
    defaults: &mut DefaultHandlers,
    mime: String,
    id: Option<String>,
    now: std::time::Instant,
) {
    if defaults.len() >= DEFAULTS_LIMIT {
        defaults.retain(|_, (_, at)| now.saturating_duration_since(*at) < DEFAULT_TTL);
        if defaults.len() >= DEFAULTS_LIMIT {
            defaults.clear();
        }
    }
    defaults.insert(mime, (id, now));
}

/// Default desktop id for `mime` from the `mimeapps.list` files in XDG order, through the
/// stamp-cached reader that folder opens already use. The first file that names a default decides.
fn default_from_mimeapps(mime: &str) -> Option<String> {
    super::directory_open::read_mimeapps()
        .iter()
        .flatten()
        .map(|text| super::directory_open::default_in_mimeapps(text, mime))
        .find(|ids| !ids.is_empty())
        .and_then(|ids| ids.into_iter().next())
}

pub(super) fn startup_identity_for_target(
    target: &std::ffi::OsStr,
) -> Option<(String, String, String)> {
    let target_text = target.to_str();
    let mime = if let Some((scheme, _)) = target_text.and_then(|value| value.split_once("://")) {
        if scheme.is_empty()
            || !scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
        {
            return None;
        }
        format!("x-scheme-handler/{scheme}")
    } else {
        let key = mime_cache_key(target);
        let known = MIME_BY_EXTENSION
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref()?.get(&key).cloned());
        if let Some(mime) = known {
            mime
        } else {
            let now = std::time::Instant::now();
            if mime_query_recently_failed(&key, now) {
                return None;
            }
            let Some(mime) = short_command_output(
                "xdg-mime",
                &[
                    std::ffi::OsStr::new("query"),
                    std::ffi::OsStr::new("filetype"),
                    target,
                ],
                MIME_QUERY_BUDGET,
            ) else {
                record_mime_failure(key, now);
                return None;
            };
            if let Ok(mut guard) = MIME_BY_EXTENSION.lock() {
                let cache = guard.get_or_insert_with(std::collections::BTreeMap::new);
                if cache.len() >= MIME_BY_EXTENSION_LIMIT {
                    cache.clear();
                }
                cache.insert(key, mime.clone());
            }
            mime
        }
    };
    let now = std::time::Instant::now();
    let cached = {
        let guard = DEFAULTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().and_then(|map| match map.get(&mime) {
            Some((id, at)) if now.saturating_duration_since(*at) < DEFAULT_TTL => Some(id.clone()),
            _ => None,
        })
    };
    let desktop_id = if let Some(id) = cached {
        id
    } else {
        // Read from the mimeapps files, not spawned: `xdg-mime query default` took 117 ms, and the
        // open path cannot afford that.
        let id = default_from_mimeapps(&mime);
        let mut guard = DEFAULTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        remember_default(
            guard.get_or_insert_with(Default::default),
            mime,
            id.clone(),
            now,
        );
        id
    }?;
    let id = DesktopAppId::new(desktop_id);
    let mut entry = shared_application_catalog()
        .current()
        .find(&id)
        .ok()
        .cloned();
    if entry.is_none() {
        // Opener-miss trigger: the default handler may be installed after the last read.
        let _ = refresh_installed_applications_if_changed();
        entry = shared_application_catalog()
            .current()
            .find(&id)
            .ok()
            .cloned();
    }
    // The launcher view hides `NoDisplay` entries, but a user-selected default is still a
    // valid handler: the chooser view of the same catalog resolves its startup identity.
    let entry = entry.or_else(|| {
        ApplicationCatalog::discover_file_handlers()
            .ok()?
            .find(&id)
            .ok()
            .cloned()
    })?;
    Some((
        entry.application.name.clone(),
        if entry.application.icon_name.is_empty() {
            entry.application.startup_wm_class.clone()
        } else {
            entry.application.icon_name.clone()
        },
        entry.application.startup_wm_class.clone(),
    ))
}

#[cfg(test)]
mod default_handler_cache_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn default_handler_cache_prunes_expired_rows_and_stays_capped() {
        let start = Instant::now();
        let mut defaults = DefaultHandlers::new();
        for index in 0..DEFAULTS_LIMIT {
            remember_default(
                &mut defaults,
                format!("x-scheme-handler/s{index}"),
                Some("a.desktop".to_owned()),
                start,
            );
        }
        assert_eq!(defaults.len(), DEFAULTS_LIMIT);

        // Every row is past its TTL, so the next insert at the cap prunes all of them.
        let later = start + DEFAULT_TTL + Duration::from_secs(1);
        remember_default(
            &mut defaults,
            "x-scheme-handler/new".to_owned(),
            None,
            later,
        );
        assert_eq!(defaults.len(), 1);

        // Rows that are all still fresh cannot be pruned, so the cap clears the map instead.
        for index in 0..(DEFAULTS_LIMIT * 2) {
            remember_default(
                &mut defaults,
                format!("x-scheme-handler/f{index}"),
                None,
                later,
            );
            assert!(defaults.len() <= DEFAULTS_LIMIT);
        }
        assert!(defaults.contains_key(&format!("x-scheme-handler/f{}", DEFAULTS_LIMIT * 2 - 1)));
    }
}
