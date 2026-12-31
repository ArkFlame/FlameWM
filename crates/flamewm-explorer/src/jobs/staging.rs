use super::*;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

/// Prefix of a copy in progress, beside its destination. Its owner publishes or removes it.
pub(super) const PART_PREFIX: &str = ".flamewm-part-";
/// Prefix of a source that a cross-device move set aside after its copy was published. It is deleted only once
/// the copy is durable, and a sweep puts it back under its own name; it is never deleted by a sweep.
pub(super) const PARK_PREFIX: &str = ".flamewm-park-";
/// Prefix of a set-aside original whose delete has started. A sweep finishes that delete; it never restores it,
/// because part of the tree may already be gone. Same length as `PARK_PREFIX`, so a name that fits as a park still
/// fits as a purge.
pub(super) const PURGE_PREFIX: &str = ".flamewm-gone-";
/// Every hidden entry this module creates starts with this, so a listing can notice one and sweep it.
pub const HIDDEN_PREFIX: &str = ".flamewm-";

/// `<pid>-<stamp>-<seq>-`: the owning process and a tag unique within it, shared by every kind of hidden entry.
fn owner_tag() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{stamp}-{seq}-", std::process::id())
}

/// Hidden staging entry for a copy of `to`, in the same directory.
pub(super) fn staging_path(to: &Path) -> PathBuf {
    let name = to
        .file_name()
        .map_or_else(|| "item".into(), |n| n.to_string_lossy().into_owned());
    to.with_file_name(format!("{PART_PREFIX}{}{name}", owner_tag()))
}

/// Hidden name for `from` while it is set aside, in the same directory. The original name follows the tag as
/// raw bytes, so a sweep can put back the exact name.
pub(super) fn park_path(from: &Path) -> PathBuf {
    let original = from.file_name().unwrap_or(OsStr::new("item"));
    let mut name = OsString::from(format!("{PARK_PREFIX}{}", owner_tag()));
    name.push(original);
    from.with_file_name(name)
}

/// Name a set-aside original takes when its delete starts: the same owner tag and original bytes as its park name.
pub(super) fn purge_path(parked: &Path) -> PathBuf {
    let name = parked.file_name().map_or(&[][..], OsStrExt::as_bytes);
    let rest = name.strip_prefix(PARK_PREFIX.as_bytes()).unwrap_or(name);
    let mut purged = OsString::from(PURGE_PREFIX);
    purged.push(OsStr::from_bytes(rest));
    parked.with_file_name(purged)
}

/// Owner pid, creation stamp (nanoseconds since the Unix epoch) and original name bytes of a hidden entry named
/// `prefix` + `owner_tag()` + original name.
fn parse_hidden<'a>(name: &'a [u8], prefix: &str) -> Option<(u32, u128, &'a [u8])> {
    let rest = name.strip_prefix(prefix.as_bytes())?;
    let mut fields = rest.splitn(4, |byte| *byte == b'-');
    let pid = std::str::from_utf8(fields.next()?)
        .ok()?
        .parse::<u32>()
        .ok()?;
    let stamp = std::str::from_utf8(fields.next()?)
        .ok()?
        .parse::<u128>()
        .ok()?;
    fields.next()?; // sequence
    let original = fields.next().filter(|original| !original.is_empty())?;
    Some((pid, stamp, original))
}

/// `/proc/<pid>/stat` start times are in clock ticks since boot; Linux fixes the userspace tick rate at 100 Hz.
const USER_HZ: u128 = 100;
/// `btime` is whole seconds, so a process may appear to start up to a second after its entry was stamped.
const START_MARGIN_NANOS: u128 = 2_000_000_000;

fn boot_time_secs() -> Option<u128> {
    fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("btime ")?.trim().parse::<u128>().ok())
}

/// Wall-clock start of process `pid`, in nanoseconds since the Unix epoch.
fn process_start_nanos(pid: u32) -> Option<u128> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is parenthesised and may hold spaces; the fields after its last ')' start at field 3, so
    // starttime (field 22) is the 20th of them.
    let ticks = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse::<u128>()
        .ok()?;
    Some(boot_time_secs()? * 1_000_000_000 + ticks * 1_000_000_000 / USER_HZ)
}

/// Whether process `pid` may still own a hidden entry stamped at `stamp`. A pid is gone when `/proc` lacks it, or
/// when it was reused: the owner created its entry after it started, so a process that started later than that is
/// a different one. When the start time cannot be read, the owner is assumed alive, so nothing is cleared.
pub(super) fn owner_alive(pid: u32, stamp: u128) -> bool {
    if pid == std::process::id() {
        return true;
    }
    if !Path::new("/proc").join(pid.to_string()).exists() {
        return false;
    }
    process_start_nanos(pid).is_none_or(|started| started <= stamp + START_MARGIN_NANOS)
}

/// Staging entries this process is writing right now. A copy removes its entry
/// on every outcome; the registry lets a shutting-down UI make sure nothing is
/// left behind before the process exits.
struct StagingRegistry {
    entries: Mutex<Vec<PathBuf>>,
    /// Signalled whenever the last staging entry is forgotten or swept, so a
    /// closing window parks instead of polling every 10 ms.
    idle: Condvar,
}

fn staging_registry() -> &'static StagingRegistry {
    static REGISTRY: OnceLock<StagingRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| StagingRegistry {
        entries: Mutex::new(Vec::new()),
        idle: Condvar::new(),
    })
}

fn lock_staging() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    staging_registry()
        .entries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Tracks `staging` as in-progress output.
pub fn register_staging(staging: &Path) {
    lock_staging().push(staging.to_path_buf());
}

/// Stops tracking `staging` (it was published or already removed).
pub fn forget_staging(staging: &Path) {
    let empty = {
        let mut entries = lock_staging();
        entries.retain(|entry| entry != staging);
        entries.is_empty()
    };
    if empty {
        staging_registry().idle.notify_all();
    }
}

/// Removes every tracked staging entry. Returns how many existed, so the caller
/// can report whether an interrupted transfer left anything behind.
#[must_use]
pub fn cleanup_staging() -> usize {
    let entries = std::mem::take(&mut *lock_staging());
    for entry in &entries {
        let _ = discard_staging(entry);
    }
    if !entries.is_empty() {
        staging_registry().idle.notify_all();
    }
    entries.len()
}

/// Waits until no staging entry is tracked or `timeout` elapses. Used when the
/// window closes: the worker observes the cancel and cleans up, and only then
/// does the process exit. The wait is woken by `forget_staging`, so a closing
/// window sleeps instead of polling.
#[must_use]
pub fn await_staging_idle(timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    let mut entries = lock_staging();
    loop {
        if entries.is_empty() {
            return true;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return false;
        }
        entries = staging_registry()
            .idle
            .wait_timeout(entries, deadline - now)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
}

/// Clears what a process that is no longer running left in `dir`. An unpublished copy is deleted, because its
/// source is still in place. A set-aside original is put back under its own name, and stays hidden with a warning
/// when that name is taken; it is never deleted. A purge (a set-aside original whose delete had started) is
/// finished: its copy was verified and is durable, and a partly deleted tree must not come back. Each entry it
/// could not clear gets one warning. Nothing happens without `/proc`, where liveness cannot be checked.
#[must_use]
pub fn sweep_dead_parts(dir: &Path) -> Vec<String> {
    let mut warnings = Vec::new();
    if !Path::new("/proc/self").exists() {
        return warnings;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return warnings;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if let Some((pid, stamp, _)) = parse_hidden(name.as_bytes(), PART_PREFIX)
            .or_else(|| parse_hidden(name.as_bytes(), PURGE_PREFIX))
            && !owner_alive(pid, stamp)
        {
            if let Err(error) = discard_staging(&path) {
                warnings.push(format!("could not remove {}: {error}", path.display()));
            }
        } else if let Some((pid, stamp, original)) = parse_hidden(name.as_bytes(), PARK_PREFIX)
            && !owner_alive(pid, stamp)
        {
            let target = dir.join(OsStr::from_bytes(original));
            if let Err(error) = rename_into(&path, &target, false) {
                warnings.push(format!(
                    "{} was set aside by an interrupted move and could not be put back as {}: {error}",
                    path.display(),
                    target.display()
                ));
            }
        }
    }
    warnings
}
