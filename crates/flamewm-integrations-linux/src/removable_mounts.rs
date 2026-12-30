//! Remembered filesystem UUIDs, mounted again when present. The session's
//! `RemovableMountWorker` runs remount passes; Explorer shares the helpers here.
//!
//! Mounted removable filesystems are remembered, as are filesystems explicitly mounted in
//! Explorer. A manual unmount or eject is suppressed for the rest of the login session, or
//! until the device disappears and is replugged. Suppression entries are tagged with the
//! boot and login session, so a later login starts clean.
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::background;
use crate::device_watch::DeviceWatch;

/// Filesystem UUIDs are short ASCII tokens; anything else in the state file is dropped.
const MAX_UUID_LEN: usize = 64;

/// One present removable filesystem as the explorer sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub uuid: String,
    /// Kernel block name without `/dev/`, for example `sdb1`.
    pub block: String,
    pub removable: bool,
    pub mounted: bool,
}

/// What one pass should do. `mount` holds block names to hand to udisks2.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub remember: Vec<String>,
    pub mount: Vec<String>,
}

/// Remembered UUIDs (persisted) and the UUIDs seen mounted at the previous pass (session only).
#[derive(Debug, Default)]
pub struct Memory {
    pub known: Vec<String>,
    pub seen_mounted: BTreeSet<String>,
}

/// `$XDG_STATE_HOME/flamewm/removable-mounts`, else `~/.local/state/flamewm/removable-mounts`.
#[must_use]
pub fn state_path() -> PathBuf {
    let base = flamewm_api::paths::xdg_dir("XDG_STATE_HOME", ".local/state")
        .unwrap_or_else(|| PathBuf::from(".local/state"));
    base.join("flamewm").join("removable-mounts")
}

fn valid_uuid(uuid: &str) -> bool {
    !uuid.is_empty()
        && uuid.len() <= MAX_UUID_LEN
        && uuid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Parses the state file: one UUID per line, invalid lines and duplicates ignored.
pub fn parse(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim) {
        if valid_uuid(line) && !out.iter().any(|known| known == line) {
            out.push(line.to_owned());
        }
    }
    out
}

/// Reads the remembered UUIDs. A missing file is an empty list. Any other read error is returned, so
/// the caller never saves an empty list over a state file it could not read. Bytes that are not
/// UTF-8 are decoded lossily: `parse` keeps the valid UUID lines, so only an I/O failure is unreadable.
pub fn read_known(path: &Path) -> io::Result<Vec<String>> {
    match fs::read(path) {
        Ok(bytes) => Ok(parse(&String::from_utf8_lossy(&bytes))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Per-save sequence number, so two saves in one process never share a temporary file.
static SAVE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Writes the list through a temporary file, so a crash never leaves a truncated state file.
pub fn save(path: &Path, known: &[String]) -> io::Result<()> {
    let mut text = String::new();
    for uuid in known.iter().filter(|uuid| valid_uuid(uuid)) {
        text.push_str(uuid);
        text.push('\n');
    }
    write_atomic(path, &text)
}

/// Atomically replaces `path` with `text` through a per-writer temporary file.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // The explorer and the session worker both save this file. A shared temporary name lets one
    // writer truncate or rename the other's file mid-write, so each save gets `<pid>.<n>.tmp`
    // (the same scheme as `session_env`).
    let sequence = SAVE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("{}.{sequence}.tmp", std::process::id()));
    let written = fs::File::create(&temp).and_then(|mut file| {
        file.write_all(text.as_bytes())?;
        file.sync_all()
    });
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        // A failed write or rename must not leave a stray temporary in the state directory.
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Exclusive `flock` on `<state>.lock`, held until the handle drops. None when the lock file cannot be
/// created or locked (for example, an unwritable state directory).
fn open_lock(path: &Path) -> Option<fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ok()?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .ok()?;
    file.lock().ok()?;
    Some(file)
}

/// One read-modify-write of the state file. `edit` sees the file as it is now, under the exclusive
/// lock, so the explorer and the session worker cannot drop each other's change. The file is saved
/// when `edit` reports a change. A missing lock or an unreadable state file fails the update before
/// `edit` runs, and the file is left as it is: two writers must never race on this file.
pub fn update<T>(path: &Path, edit: impl FnOnce(&mut Memory) -> (bool, T)) -> io::Result<T> {
    let _lock = open_lock(path)
        .ok_or_else(|| io::Error::other("cannot lock remembered filesystem state"))?;
    let mut memory = Memory {
        known: read_known(path)?,
        seen_mounted: BTreeSet::new(),
    };
    let (changed, value) = edit(&mut memory);
    if changed {
        save(path, &memory.known)?;
    }
    Ok(value)
}

/// Session-scoped suppression list, protected by the same lock as the remembered list.
fn suppression_path(path: &Path) -> PathBuf {
    path.with_extension("suppressed")
}

/// Login-session identity: the kernel boot id plus the login session id, falling back to the
/// session supervisor pid when `XDG_SESSION_ID` is absent. A new login changes this token even
/// without a reboot; a window-manager restart inside one login keeps it.
fn current_session_token() -> String {
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown-boot".to_owned());
    let session = ["XDG_SESSION_ID", "FLAMEWM_SESSION_SUPERVISOR_PID"]
        .into_iter()
        .find_map(|key| {
            std::env::var(key).ok().and_then(|value| {
                let value = value.trim();
                (!value.is_empty()
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
                .then(|| value.to_owned())
            })
        })
        .unwrap_or_else(|| "unknown-session".to_owned());
    format!("{boot}:{session}")
}

/// Parses a suppression file for `token`. A missing or other-session file has no active entries.
fn parse_suppressed(text: &str, token: &str) -> Vec<String> {
    let expected = format!("v1 {token}");
    let mut lines = text.lines().map(str::trim);
    if lines.next() != Some(expected.as_str()) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in lines {
        if valid_uuid(line) && !out.iter().any(|known| known == line) {
            out.push(line.to_owned());
        }
    }
    out
}

/// Reads the active suppression entries for `token`; a missing file is empty.
fn read_suppressed(path: &Path, token: &str) -> io::Result<Vec<String>> {
    match fs::read(path) {
        Ok(bytes) => Ok(parse_suppressed(&String::from_utf8_lossy(&bytes), token)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Writes suppression entries tagged with `token`, atomically.
fn write_suppressed(path: &Path, token: &str, entries: &[String]) -> io::Result<()> {
    let mut text = format!("v1 {token}\n");
    for uuid in entries.iter().filter(|uuid| valid_uuid(uuid)) {
        text.push_str(uuid);
        text.push('\n');
    }
    write_atomic(path, &text)
}

/// Edits the active suppression list. The caller holds the state lock.
fn update_suppressed_locked(
    path: &Path,
    token: &str,
    edit: impl FnOnce(&mut Vec<String>) -> bool,
) -> io::Result<()> {
    let suppression = suppression_path(path);
    let mut entries = read_suppressed(&suppression, token)?;
    if edit(&mut entries) {
        write_suppressed(&suppression, token, &entries)?;
    }
    Ok(())
}

/// Sets or clears one suppression entry for `token`, under the state lock.
fn suppress_at(path: &Path, token: &str, uuid: &str, suppressed: bool) -> io::Result<()> {
    if !valid_uuid(uuid) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid filesystem UUID",
        ));
    }
    let _lock = open_lock(path)
        .ok_or_else(|| io::Error::other("cannot lock remembered filesystem state"))?;
    update_suppressed_locked(path, token, |entries| {
        let present = entries.iter().any(|entry| entry == uuid);
        if present == suppressed {
            return false;
        }
        entries.retain(|entry| entry != uuid);
        if suppressed {
            entries.push(uuid.to_owned());
        }
        true
    })
}

/// Drops suppression entries whose device vanished, so a replugged drive automounts again.
/// The caller holds the state lock.
fn prune_suppressed_locked(state: &Path, token: &str, devices: &[Device]) -> io::Result<()> {
    update_suppressed_locked(state, token, |entries| {
        let before = entries.len();
        entries.retain(|uuid| devices.iter().any(|device| &device.uuid == uuid));
        entries.len() != before
    })
}

/// Set or clear explicit user intent before operating on a filesystem. Suppression lasts for
/// the current login session, or until the device disappears and is replugged.
pub fn suppress(uuid: &str, suppressed: bool) -> io::Result<()> {
    suppress_at(&state_path(), &current_session_token(), uuid, suppressed)
}

impl Memory {
    /// Adds `uuid` to the remembered list; returns true when the list changed.
    pub fn remember(&mut self, uuid: &str) -> bool {
        if !valid_uuid(uuid) || self.known.iter().any(|known| known == uuid) {
            return false;
        }
        self.known.push(uuid.to_owned());
        true
    }

    /// Removes `uuid` from the remembered list; returns true when it was there.
    pub fn forget(&mut self, uuid: &str) -> bool {
        let before = self.known.len();
        self.known.retain(|known| known != uuid);
        self.known.len() != before
    }

    /// Applies a pass result to the remembered list and records what is mounted now.
    pub fn apply(&mut self, plan: &Plan, devices: &[Device]) -> bool {
        let mut changed = false;
        for uuid in &plan.remember {
            changed |= self.remember(uuid);
        }
        // Retain a mounted observation until the device disappears. An unmount while
        // present suppresses subsequent automatic mounts, without forgetting the UUID.
        self.seen_mounted
            .retain(|uuid| devices.iter().any(|device| &device.uuid == uuid));
        self.seen_mounted
            .extend(devices.iter().filter(|d| d.mounted).map(|d| d.uuid.clone()));
        changed
    }
}

/// Decides the mounts and remembers for one pass. Pure: no udisks, no filesystem access.
#[must_use]
pub fn plan(memory: &Memory, devices: &[Device]) -> Plan {
    let mut plan = Plan::default();
    for device in devices.iter().filter(|d| valid_uuid(&d.uuid)) {
        let known = memory.known.contains(&device.uuid);
        if device.mounted {
            if device.removable && !known && !plan.remember.contains(&device.uuid) {
                plan.remember.push(device.uuid.clone());
            }
        } else if known
            && !memory.seen_mounted.contains(&device.uuid)
            && !plan.mount.contains(&device.block)
        {
            plan.mount.push(device.block.clone());
        }
    }
    plan
}

/// Removes control characters and caps the length of a udisks2 error message.
fn bounded_message(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Mount-table escapes used by `/proc/self/mountinfo` mount points.
#[must_use]
pub fn unescape_mount(text: &str) -> String {
    text.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

/// Mounted block devices from `/proc/self/mountinfo` text: `(block_name, mount_point)` for every
/// `/dev/<name>` source, whatever the mount point. Field layout: id parent maj:min root `mount_point`
/// opts [optional...] - fstype source superopts.
#[must_use]
pub fn mounted_block_devices(mountinfo: &str) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    // Set lookup keeps the dedupe linear on large tables (many bind mounts, container overlays).
    let mut seen: BTreeSet<(String, PathBuf)> = BTreeSet::new();
    for line in mountinfo.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(separator) = fields.iter().position(|field| *field == "-") else {
            continue;
        };
        let (Some(mount), Some(source)) = (fields.get(4), fields.get(separator + 2)) else {
            continue;
        };
        let Some(block_name) = source
            .strip_prefix("/dev/")
            .filter(|name| !name.is_empty() && !name.contains('/'))
        else {
            continue;
        };
        let entry = (block_name.to_owned(), PathBuf::from(unescape_mount(mount)));
        if seen.insert(entry.clone()) {
            out.push(entry);
        }
    }
    out
}

/// True when sysfs marks the block device, or its parent disk, as removable.
#[must_use]
pub fn is_removable_in(sys_block_root: &Path, block_name: &str) -> bool {
    let flag =
        |dir: PathBuf| fs::read_to_string(dir.join("removable")).is_ok_and(|v| v.trim() == "1");
    let dev = sys_block_root.join(block_name);
    flag(dev.clone()) || flag(dev.join(".."))
}

#[must_use]
pub fn is_removable(block_name: &str) -> bool {
    is_removable_in(Path::new("/sys/class/block"), block_name)
}

/// Accepts only `/dev/<name>` block paths without shell metacharacters or traversal.
#[must_use]
pub fn valid_device_path(device: &str) -> bool {
    device.strip_prefix("/dev/").is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 255
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

/// Argument vector for one `udisksctl` call. Eject is a power-off of the device; no shell is involved.
pub fn udisks_args(action: &str, device: &str) -> Result<Vec<String>, String> {
    if !matches!(action, "mount" | "unmount" | "eject" | "power-off") {
        return Err(format!("Unsupported device action {action}"));
    }
    if !valid_device_path(device) {
        return Err("Refusing invalid device path".into());
    }
    let subcommand = if action == "eject" {
        "power-off"
    } else {
        action
    };
    Ok(vec![
        subcommand.to_owned(),
        "-b".to_owned(),
        device.to_owned(),
    ])
}

/// Upper bound for one `udisksctl` call. udisks2 can block while a filesystem is flushed, and the
/// mount calls run on the remount worker's thread, which serves every device event, so a hung child
/// must not stall that thread forever.
pub const UDISKS_TIMEOUT: Duration = Duration::from_secs(60);
/// Runs `program args` and waits at most `timeout`. On timeout the child is killed and reaped. Output
/// comes from the shared bounded helper, so a grandchild that keeps a pipe open cannot block the
/// caller: pipes are collected for one short grace period after the child exits, then abandoned.
pub fn run_bounded(program: &str, args: &[String], timeout: Duration) -> Result<Output, String> {
    flamewm_platform::subprocess::output_bounded(Command::new(program).args(args), timeout).map_err(
        |error| match error.kind() {
            io::ErrorKind::NotFound => format!("{program} unavailable: {error}"),
            io::ErrorKind::TimedOut => format!("{program} timed out after {} s", timeout.as_secs()),
            _ => format!("{program} wait failed: {error}"),
        },
    )
}

/// True for udisks2's AlreadyMounted error, by its D-Bus error name or its message.
fn already_mounted(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("alreadymounted") || lower.contains("already mounted")
}

/// Runs `udisksctl` for one device operation. Returns trimmed stdout on success, a bounded stderr message on failure.
/// Callers run this on a worker thread: the wait is bounded by [`UDISKS_TIMEOUT`].
/// The explorer and the session both mount remembered drives, so a mount that finds the device already
/// mounted by the other one has what it asked for and succeeds.
pub fn udisks_action(action: &str, device: &str) -> Result<String, String> {
    let args = udisks_args(action, device)?;
    let output = run_bounded("udisksctl", &args, UDISKS_TIMEOUT)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout)
            .trim()
            .chars()
            .take(512)
            .collect())
    } else {
        let message = bounded_message(&String::from_utf8_lossy(&output.stderr));
        if action == "mount" && already_mounted(&message) {
            Ok(String::new())
        } else {
            Err(message)
        }
    }
}

/// Filesystem UUID and block name pairs from a `/dev/disk/by-uuid` directory (present filesystems only).
#[must_use]
pub fn uuid_blocks(by_uuid: &Path) -> Vec<(String, String)> {
    let Ok(entries) = fs::read_dir(by_uuid) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let uuid = entry.file_name().to_string_lossy().into_owned();
            let target = fs::read_link(entry.path()).ok()?;
            let block = target.file_name()?.to_string_lossy().into_owned();
            Some((uuid, block))
        })
        .collect()
}

#[must_use]
pub fn by_uuid_dir() -> PathBuf {
    PathBuf::from("/dev/disk/by-uuid")
}

/// udev's per-device database: one `b<major>:<minor>` record per block device.
#[must_use]
pub fn udev_data_dir() -> PathBuf {
    PathBuf::from("/run/udev/data")
}

/// True when udev's record for the block device `maj_min` (`179:2`) carries `UDISKS_IGNORE=1`.
/// udisks2 sets that on the partitions it hides (EFI system, Ventoy's VTOYEFI), and Solid reads it
/// as `HintIgnore`. A missing or unreadable record, or a malformed number, answers false.
#[must_use]
pub fn udisks_ignored_in(data_dir: &Path, maj_min: &str) -> bool {
    let well_formed =
        maj_min.contains(':') && maj_min.bytes().all(|b| b.is_ascii_digit() || b == b':');
    well_formed
        && fs::read_to_string(data_dir.join(format!("b{maj_min}")))
            .is_ok_and(|text| text.lines().any(|line| line == "E:UDISKS_IGNORE=1"))
}

/// Removable filesystems present now, with their mount state. Pure: the caller supplies every input.
pub fn removable_devices(
    pairs: &[(String, String)],
    mounted: &[(String, PathBuf)],
    is_removable: impl Fn(&str) -> bool,
) -> Vec<Device> {
    pairs
        .iter()
        .map(|(uuid, block)| Device {
            uuid: uuid.clone(),
            block: block.clone(),
            removable: is_removable(block),
            mounted: mounted.iter().any(|(name, _)| name == block),
        })
        .collect()
}

/// Auto-mount backoff: the wait after the first failure, doubled per further failure, capped.
const BACKOFF_FIRST: Duration = Duration::from_secs(5);
const BACKOFF_MAX: Duration = Duration::from_secs(600);

/// Wait after the `count`-th consecutive failure of one UUID: 5 s, 10 s, 20 s, ... capped at 10 min.
#[must_use]
pub fn backoff(count: u32) -> Duration {
    // 5 s << 7 already exceeds the cap; clamping the shift keeps the multiply far from overflow.
    let shift = count.saturating_sub(1).min(16);
    BACKOFF_FIRST
        .saturating_mul(1_u32 << shift)
        .min(BACKOFF_MAX)
}

#[derive(Debug)]
struct Failure {
    count: u32,
    next_try: Instant,
    message: String,
}

/// Session-only auto-mount failure state, one entry per UUID that failed to mount. Never persisted:
/// a restart retries every remembered device once.
#[derive(Debug, Default)]
pub struct Retries {
    failed: HashMap<String, Failure>,
}

impl Retries {
    /// True when `uuid` may be mounted at `now`: it has not failed, or its backoff window has passed.
    #[must_use]
    pub fn due(&self, uuid: &str, now: Instant) -> bool {
        self.failed
            .get(uuid)
            .is_none_or(|failure| now >= failure.next_try)
    }

    /// Records a failed mount of `uuid` and schedules the next attempt. Returns true when the message
    /// differs from the last one for this UUID, so the caller logs the first failure and each change.
    pub fn record_failure(&mut self, uuid: &str, error: &str, now: Instant) -> bool {
        let failure = self
            .failed
            .entry(uuid.to_owned())
            .or_insert_with(|| Failure {
                count: 0,
                next_try: now,
                message: String::new(),
            });
        failure.count = failure.count.saturating_add(1);
        failure.next_try = now + backoff(failure.count);
        // The first failure is always reported, even with an empty message.
        if failure.count > 1 && failure.message == error {
            return false;
        }
        failure.message = error.to_owned();
        true
    }

    /// A successful mount ends the backoff for `uuid`.
    pub fn clear(&mut self, uuid: &str) {
        self.failed.remove(uuid);
    }

    /// Drops the backoff of every UUID that is no longer present, so a re-plugged device starts fresh.
    pub fn retain_present(&mut self, devices: &[Device]) {
        self.failed
            .retain(|uuid, _| devices.iter().any(|device| &device.uuid == uuid));
    }
}

/// What the remount worker keeps between passes. Session-only: nothing here is persisted.
#[derive(Debug, Default)]
pub struct Session {
    pub memory: Memory,
    pub retries: Retries,
}

/// One remount pass. Under the state lock it reads the mount table, reloads the file (the explorer may
/// have changed the remembered list since the last pass), applies the plan and saves when it changed.
/// Then it asks udisks2 to mount what the plan lists, skipping UUIDs still inside their failure backoff
/// or suppressed by a manual unmount.
/// Blocks on udisks2, so it runs on a background thread only.
pub fn remount_pass(state: &Mutex<Session>) {
    // A poisoned lock only means another pass panicked; the session holds plain maps and sets, so keep serving.
    let mut session = state.lock().unwrap_or_else(PoisonError::into_inner);
    let path = state_path();
    let token = current_session_token();
    let now = Instant::now();
    let mut devices = Vec::new();
    let mut settled = Plan::default();
    let saved = {
        let session = &mut *session;
        // The mount table is read under the file lock: Explorer records mount intent under the same
        // lock, so a plan can never judge a device by a table that predates that record.
        update(&path, |disk| {
            let mountinfo = match fs::read_to_string("/proc/self/mountinfo") {
                Ok(text) => text,
                Err(error) => {
                    // Without the mount table every mounted drive would read as unmounted and be remounted.
                    eprintln!("removable-mounts: mount table unreadable, pass skipped: {error}");
                    return (false, ());
                }
            };
            devices = removable_devices(
                &uuid_blocks(&by_uuid_dir()),
                &mounted_block_devices(&mountinfo),
                is_removable,
            );
            // Pruned only once the devices are read: an empty list would drop every failed
            // mount's backoff, so each would be retried at the next device event.
            session.retries.retain_present(&devices);
            // A suppression ends when the device disappears, so its replug mounts it again.
            if let Err(error) = prune_suppressed_locked(&path, &token, &devices) {
                eprintln!("removable-mounts: pruning suppression state failed: {error}");
            }
            disk.seen_mounted.clone_from(&session.memory.seen_mounted);
            settled = plan(disk, &devices);
            let changed = disk.apply(&settled, &devices);
            session.memory.known.clone_from(&disk.known);
            session.memory.seen_mounted.clone_from(&disk.seen_mounted);
            (changed, ())
        })
    };
    if let Err(error) = saved {
        eprintln!(
            "removable-mounts: updating {} failed: {error}",
            path.display()
        );
    }
    let enabled = flamewm_platform::settings::load_settings(
        &flamewm_api::paths::settings_path().0,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    )
    .settings
    .automount;
    let due: Vec<(String, String)> = settled
        .mount
        .iter()
        .filter_map(|block| {
            if !enabled {
                return None;
            }
            let uuid = devices.iter().find(|d| &d.block == block)?.uuid.clone();
            session
                .retries
                .due(&uuid, now)
                .then(|| (uuid, block.clone()))
        })
        .collect();
    // The udisks calls below can each block for up to `UDISKS_TIMEOUT`; the state is settled, so
    // release the lock first and let a device event queue behind a flush instead of behind all mounts.
    drop(session);
    for (uuid, block) in due {
        // Serialize the final intent check and the mount with Explorer's explicit unmount.
        // If the state cannot be read or locked, fail closed rather than undoing that intent.
        let Some(_lock) = open_lock(&path) else {
            eprintln!("removable-mounts: cannot lock state; skipping automatic mount");
            continue;
        };
        match read_suppressed(&suppression_path(&path), &token) {
            Ok(suppressed) if !suppressed.contains(&uuid) => {}
            Ok(_) => continue,
            Err(error) => {
                eprintln!("removable-mounts: cannot read suppression state: {error}");
                continue;
            }
        }
        let result = udisks_action("mount", &format!("/dev/{block}"));
        drop(_lock);
        let mut session = state.lock().unwrap_or_else(PoisonError::into_inner);
        match result {
            Ok(_) => session.retries.clear(&uuid),
            Err(error) => {
                // A failed mount never sets `seen_mounted`, so a later pass retries it once the backoff ends.
                if session
                    .retries
                    .record_failure(&uuid, &error, Instant::now())
                {
                    eprintln!("{}", mount_failure_line(&block, &error));
                    crate::mount_notice::mount_failed(&block, &error);
                }
            }
        }
    }
}

/// The log line for a failed auto-mount.
fn mount_failure_line(block: &str, error: &str) -> String {
    format!("removable-mounts: mount /dev/{block} failed: {error}")
}

/// The session's removable-media worker. It runs one remount pass at start, then one per settled
/// device change, so remembered drives come back without the explorer open.
pub struct RemovableMountWorker {
    _watch: Option<DeviceWatch>,
}

impl RemovableMountWorker {
    #[must_use]
    pub fn start() -> Self {
        let session = Arc::new(Mutex::new(Session::default()));
        let initial = Arc::clone(&session);
        if let Err(error) = thread::Builder::new()
            .name("removable-mounts".into())
            .spawn(move || {
                background::lower_current_thread();
                remount_pass(&initial);
            })
        {
            eprintln!("removable-mounts: initial mount pass not started: {error}");
        }
        // The notify closure runs on the device-watch thread; lowering is idempotent and rare.
        let watch = match DeviceWatch::spawn(move || {
            background::lower_current_thread();
            remount_pass(&session);
        }) {
            Ok(watch) => Some(watch),
            Err(error) => {
                eprintln!(
                    "removable-mounts: device watch unavailable, no hot-plug remount: {error}"
                );
                None
            }
        };
        Self { _watch: watch }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(uuid: &str, block: &str, removable: bool, mounted: bool) -> Device {
        Device {
            uuid: uuid.into(),
            block: block.into(),
            removable,
            mounted,
        }
    }

    fn memory(known: &[&str], seen: &[&str]) -> Memory {
        Memory {
            known: known.iter().map(|u| (*u).to_owned()).collect(),
            seen_mounted: seen.iter().map(|u| (*u).to_owned()).collect(),
        }
    }

    fn temp_state(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flamewm-removable-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("removable-mounts")
    }

    #[test]
    fn known_unmounted_device_is_mounted_again() {
        let plan = plan(
            &memory(&["abc"], &[]),
            &[device("abc", "sdb1", true, false)],
        );
        assert_eq!(
            plan,
            Plan {
                remember: vec![],
                mount: vec!["sdb1".into()]
            }
        );
    }

    #[test]
    fn mounted_device_is_remembered_even_when_mounted_by_someone_else() {
        let plan = plan(&memory(&[], &[]), &[device("abc", "sdb1", true, true)]);
        assert_eq!(plan.remember, vec!["abc".to_owned()]);
        assert_eq!(plan.mount.len(), 0);
    }

    #[test]
    fn unmount_while_present_is_not_remounted_and_uuid_stays_remembered() {
        let devices = [device("abc", "sdb1", true, false)];
        let mut state = memory(&["abc"], &["abc"]);
        let plan = plan(&state, &devices);
        assert_eq!(plan, Plan::default());
        assert!(!state.apply(&plan, &devices));
        assert_eq!(state.known, vec!["abc".to_owned()]);
        assert!(state.seen_mounted.contains("abc"));
    }

    #[test]
    fn replugged_unmounted_device_is_mounted_again() {
        let mut state = memory(&["abc"], &["abc"]);
        let present = [device("abc", "sdb1", true, false)];
        let first = plan(&state, &present);
        assert_eq!(first, Plan::default());
        state.apply(&first, &[]);
        assert!(state.seen_mounted.is_empty());
        let second = plan(&state, &present);
        assert_eq!(second.mount, vec!["sdb1".to_owned()]);
    }

    #[test]
    fn unknown_and_internal_devices_are_never_touched() {
        let devices = [
            device("new", "sdc1", true, false),
            device("int", "nvme0n1p6", false, false),
        ];
        let plan = plan(&memory(&[], &[]), &devices);
        assert_eq!(plan, Plan::default());
    }

    #[test]
    fn a_known_uuid_mounts_even_when_sysfs_does_not_mark_the_disk_removable() {
        // Some USB SSDs report removable=0; once the user has mounted one it is remembered.
        let plan = plan(
            &memory(&["usb-ssd"], &[]),
            &[device("usb-ssd", "sdb1", false, false)],
        );
        assert_eq!(plan.mount, vec!["sdb1".to_owned()]);
    }

    #[test]
    fn suppression_is_scoped_to_the_login_session() {
        let path = temp_state("suppressed-session");
        suppress_at(&path, "boot:one", "abc", true).expect("suppress first session");
        assert_eq!(
            read_suppressed(&suppression_path(&path), "boot:one").expect("read"),
            vec!["abc".to_owned()]
        );
        assert!(
            read_suppressed(&suppression_path(&path), "boot:two")
                .expect("read")
                .is_empty(),
            "a new login must not inherit the previous session's suppression"
        );
        suppress_at(&path, "boot:two", "def", true).expect("suppress second session");
        assert_eq!(
            read_suppressed(&suppression_path(&path), "boot:two").expect("read"),
            vec!["def".to_owned()]
        );
        assert!(
            read_suppressed(&suppression_path(&path), "boot:one")
                .expect("read")
                .is_empty(),
            "writing a new session replaces the stale session entries"
        );
        suppress_at(&path, "boot:two", "def", false).expect("clear second session");
        assert!(
            read_suppressed(&suppression_path(&path), "boot:two")
                .expect("read")
                .is_empty()
        );
        let _ = fs::remove_dir_all(path.parent().expect("state dir"));
    }

    #[test]
    fn suppression_ends_when_the_device_disappears_so_replug_mounts_again() {
        let path = temp_state("suppressed-replug");
        let token = "boot:session";
        suppress_at(&path, token, "abc", true).expect("suppress");
        let present = [device("abc", "sdb1", true, false)];
        prune_suppressed_locked(&path, token, &present).expect("prune present");
        assert_eq!(
            read_suppressed(&suppression_path(&path), token).expect("read"),
            vec!["abc".to_owned()],
            "the device is still present, so the unmount stays suppressed"
        );
        prune_suppressed_locked(&path, token, &[]).expect("prune absent");
        assert!(
            read_suppressed(&suppression_path(&path), token)
                .expect("read")
                .is_empty(),
            "unplugging clears the suppression, so the replug is mounted"
        );
        let _ = fs::remove_dir_all(path.parent().expect("state dir"));
    }

    #[test]
    fn suppression_parser_keeps_only_valid_entries_for_its_session() {
        let text = "v1 boot:session\nabc\nbad uuid\nabc\ndef\n";
        assert_eq!(
            parse_suppressed(text, "boot:session"),
            vec!["abc".to_owned(), "def".to_owned()]
        );
        assert!(parse_suppressed(text, "boot:other").is_empty());
        assert!(parse_suppressed("abc\n", "boot:session").is_empty());
        assert!(parse_suppressed("", "boot:session").is_empty());
    }

    #[test]
    fn user_mount_after_eject_is_remembered_again() {
        let mut state = memory(&[], &[]);
        assert!(state.remember("abc"));
        assert_eq!(state.known, vec!["abc".to_owned()]);
        assert!(!state.remember("abc"));
    }

    #[test]
    fn apply_updates_known_and_seen_for_the_next_pass() {
        let devices = [
            device("abc", "sdb1", true, true),
            device("old", "sdc1", true, false),
        ];
        let mut state = memory(&["old"], &[]);
        let plan = plan(&state, &devices);
        assert_eq!(plan.mount, vec!["sdc1".to_owned()]);
        assert!(state.apply(&plan, &devices));
        assert_eq!(state.known, vec!["old".to_owned(), "abc".to_owned()]);
        assert_eq!(state.seen_mounted, BTreeSet::from(["abc".to_owned()]));
    }

    #[test]
    fn invalid_uuids_are_dropped_on_parse_and_duplicates_collapse() {
        let text = "abc-1\n\nbad uuid\n../etc\nabc-1\n  def  \n";
        assert_eq!(parse(text), vec!["abc-1".to_owned(), "def".to_owned()]);
        assert_eq!(parse(&"x".repeat(MAX_UUID_LEN + 1)).len(), 0);
    }

    #[test]
    fn mountinfo_unescapes_mount_points_and_dedupes_bind_mounts() {
        let text = "36 35 8:17 / /mnt/My\\040Disk rw - ext4 /dev/sdb1 rw\n\
                    37 35 8:17 / /mnt/My\\040Disk rw - ext4 /dev/sdb1 rw\n\
                    bad line\n\
                    38 35 0:5 / /x rw - tmpfs tmpfs rw\n";
        assert_eq!(
            mounted_block_devices(text),
            vec![("sdb1".to_owned(), PathBuf::from("/mnt/My Disk"))]
        );
    }

    #[test]
    fn failed_auto_mount_line_names_the_block_and_the_error() {
        assert_eq!(
            mount_failure_line("sdb1", "udisksctl unavailable"),
            "removable-mounts: mount /dev/sdb1 failed: udisksctl unavailable"
        );
    }

    #[test]
    fn backoff_doubles_from_five_seconds_and_caps_at_ten_minutes() {
        let secs = |count| backoff(count).as_secs();
        assert_eq!(secs(0), 5);
        assert_eq!(secs(1), 5);
        assert_eq!(secs(2), 10);
        assert_eq!(secs(3), 20);
        assert_eq!(secs(7), 320);
        assert_eq!(secs(8), 600);
        assert_eq!(secs(30), 600);
        assert_eq!(secs(u32::MAX), 600);
    }

    #[test]
    fn failing_uuid_is_attempted_once_per_window_over_twenty_passes() {
        let mut retries = Retries::default();
        let start = Instant::now();
        let mut attempts = Vec::new();
        for pass in 0..20_u32 {
            let now = start + Duration::from_secs(u64::from(pass));
            if retries.due("abc", now) {
                attempts.push(pass);
                retries.record_failure("abc", "no key", now);
            }
        }
        // Attempts at 0 s, then 5 s after the first failure, then 10 s after the second.
        assert_eq!(attempts, vec![0, 5, 15]);
    }

    #[test]
    fn success_clears_the_backoff_and_failure_log_repeats_only_on_change() {
        let mut retries = Retries::default();
        let start = Instant::now();
        assert!(retries.record_failure("abc", "no key", start));
        assert!(!retries.record_failure("abc", "no key", start));
        assert!(retries.record_failure("abc", "dead filesystem", start));
        assert!(!retries.due("abc", start + Duration::from_secs(1)));
        retries.clear("abc");
        assert!(retries.due("abc", start));
        assert!(retries.record_failure("abc", "no key", start));
    }

    #[test]
    fn empty_error_message_is_still_reported_once() {
        let mut retries = Retries::default();
        let start = Instant::now();
        assert!(retries.record_failure("abc", "", start));
        assert!(!retries.record_failure("abc", "", start));
    }

    #[test]
    fn vanished_device_loses_its_backoff() {
        let mut retries = Retries::default();
        let start = Instant::now();
        retries.record_failure("abc", "no key", start);
        retries.retain_present(&[device("other", "sdc1", true, false)]);
        assert!(retries.due("abc", start));
        retries.retain_present(&[device("abc", "sdb1", true, false)]);
        assert!(retries.due("abc", start));
    }

    #[test]
    fn concurrent_updates_match_a_serial_replay() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-removable-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("removable-mounts");
        // Each edit runs under the state lock, so recording it inside the edit gives the lock order.
        let applied: Mutex<Vec<(bool, String)>> = Mutex::new(Vec::new());
        let path_ref = path.as_path();
        let applied_ref = &applied;
        thread::scope(|scope| {
            for remember in [true, false] {
                scope.spawn(move || {
                    for step in 0..200 {
                        let uuid = format!("uuid-{}", step % 4);
                        update(path_ref, |memory| {
                            let changed = if remember {
                                memory.remember(&uuid)
                            } else {
                                memory.forget(&uuid)
                            };
                            applied_ref
                                .lock()
                                .expect("record lock")
                                .push((remember, uuid.clone()));
                            (changed, ())
                        })
                        .expect("update saves");
                    }
                });
            }
        });
        let mut expected = Memory::default();
        for (remember, uuid) in applied.into_inner().expect("record lock") {
            if remember {
                expected.remember(&uuid);
            } else {
                expected.forget(&uuid);
            }
        }
        assert_eq!(read_known(&path).expect("state file reads"), expected.known);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_path_is_under_the_flamewm_state_dir() {
        assert!(state_path().ends_with("flamewm/removable-mounts"));
    }

    #[test]
    fn save_succeeds_while_the_shared_legacy_temp_name_is_taken() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-removable-save-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("removable-mounts");
        // Another writer's temporary file stands in for a directory at the old shared name, which
        // makes the old `File::create` fail deterministically.
        fs::create_dir_all(path.with_extension("tmp")).expect("occupy the legacy temp name");
        save(&path, &["abc-123".to_owned()]).expect("save beside a busy temp name");
        assert_eq!(
            read_known(&path).expect("state file reads"),
            vec!["abc-123".to_owned()]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_state_file_is_not_read_as_empty_nor_overwritten() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-removable-unreadable-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("removable-mounts");
        // A directory where the state file belongs: reading it fails with a kind other than NotFound.
        // (A file with mode 000 would do the same, but the test runner may be root.)
        fs::create_dir_all(&path).expect("occupy the state path");
        let ran = std::cell::Cell::new(false);
        let result = update(&path, |memory| {
            ran.set(true);
            (memory.remember("abc"), ())
        });
        assert!(result.is_err(), "a read failure must fail the update");
        assert!(
            !ran.get(),
            "the edit must not run against an empty list in place of an unreadable file"
        );
        assert!(path.is_dir(), "the unreadable state must be left in place");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_file_with_non_utf8_bytes_keeps_its_valid_uuid_lines() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-removable-utf8-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create state dir");
        let path = dir.join("removable-mounts");
        fs::write(&path, b"abc\n\xff\xfe\ndef\n").expect("write state file");
        assert_eq!(
            read_known(&path).expect("non-UTF-8 bytes still read"),
            vec!["abc".to_owned(), "def".to_owned()]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounded_run_returns_stdout_of_a_fast_child() {
        let args = vec!["-c".to_owned(), "echo done".to_owned()];
        let output = run_bounded("sh", &args, Duration::from_secs(10)).expect("sh runs");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "done");
    }

    #[test]
    fn bounded_run_kills_a_child_that_outlives_the_timeout() {
        let args = vec!["-c".to_owned(), "sleep 30".to_owned()];
        let started = Instant::now();
        let error =
            run_bounded("sh", &args, Duration::from_millis(200)).expect_err("sleep must time out");
        assert!(error.contains("timed out"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn bounded_run_reports_a_missing_program() {
        let error = run_bounded("/nonexistent/flamewm-test-binary", &[], UDISKS_TIMEOUT)
            .expect_err("missing program");
        assert!(
            error.starts_with("/nonexistent/flamewm-test-binary unavailable"),
            "{error}"
        );
    }

    #[test]
    fn bounded_run_returns_when_a_grandchild_keeps_the_pipes_open() {
        // The background `sleep` inherits both pipes and outlives the shell, so neither pipe sees EOF.
        let args = vec!["-c".to_owned(), "sleep 10 & echo out".to_owned()];
        let started = Instant::now();
        let output = run_bounded("sh", &args, Duration::from_secs(30)).expect("sh exits");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "out");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn udisks_ignore_is_read_from_the_udev_record_of_one_device() {
        let dir = std::env::temp_dir().join(format!("flamewm-udev-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // The VTOYEFI record as udisks2 annotates it, and the exFAT data partition without the flag.
        fs::write(
            dir.join("b179:2"),
            "S:disk/by-label/VTOYEFI\nI:20912254203\nE:ID_FS_LABEL=VTOYEFI\nE:UDISKS_IGNORE=1\n",
        )
        .unwrap();
        fs::write(
            dir.join("b179:1"),
            "S:disk/by-label/Sandisk\nE:ID_FS_LABEL=Sandisk\nE:ID_PART_ENTRY_TYPE=0x7\n",
        )
        .unwrap();
        // A flag spelled differently, and a record that only mentions the key, do not count.
        fs::write(dir.join("b8:1"), "E:UDISKS_IGNORE=0\nE:UDISKS_IGNORE_X=1\n").unwrap();
        assert!(udisks_ignored_in(&dir, "179:2"));
        assert!(!udisks_ignored_in(&dir, "179:1"));
        assert!(!udisks_ignored_in(&dir, "8:1"));
        // No record, or a number that cannot name a device record, answers false.
        assert!(!udisks_ignored_in(&dir, "179:9"));
        assert!(!udisks_ignored_in(&dir, "../179:2"));
        assert!(!udisks_ignored_in(&dir, ""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn already_mounted_is_recognised_by_error_name_or_message() {
        assert!(already_mounted(
            "Error mounting /dev/sdb1: GDBus.Error:org.freedesktop.UDisks2.Error.AlreadyMounted: Device /dev/sdb1 is already mounted at `/media/u/USB'."
        ));
        assert!(already_mounted("Device is already mounted"));
        assert!(!already_mounted(
            "Error mounting /dev/sdb1: Wrong medium type"
        ));
        assert!(!already_mounted(""));
    }
}
