//! Remembered removable filesystems: the UUIDs the user mounted, so they are mounted again when
//! present. The session's `RemovableMountWorker` runs the remount passes; the explorer shares the
//! mountinfo/sysfs/udisks2 helpers here. This module owns the state file and the pure rules.
//!
//! Rules, per present removable filesystem:
//! - mounted now: remember it;
//! - unmounted, remembered, and not seen mounted at the previous pass: mount it;
//! - unmounted, remembered, and seen mounted at the previous pass: the user unmounted it, so forget it.
//!
//! An explicit user eject or unmount forgets the UUID before the action runs.
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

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
    pub forget: Vec<String>,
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

#[must_use]
pub fn load(path: &Path) -> Vec<String> {
    parse(&fs::read_to_string(path).unwrap_or_default())
}

/// Per-save sequence number, so two saves in one process never share a temporary file.
static SAVE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Writes the list through a temporary file, so a crash never leaves a truncated state file.
pub fn save(path: &Path, known: &[String]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut text = String::new();
    for uuid in known.iter().filter(|uuid| valid_uuid(uuid)) {
        text.push_str(uuid);
        text.push('\n');
    }
    // The explorer and the session worker both save this file. A shared temporary name lets one
    // writer truncate or rename the other's file mid-write, so each save gets `<pid>.<n>.tmp`
    // (the same scheme as `session_env`).
    let sequence = SAVE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("{}.{sequence}.tmp", std::process::id()));
    let mut file = fs::File::create(&temp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temp, path)
}

impl Memory {
    #[must_use]
    pub fn load(path: &Path) -> Self {
        Self {
            known: load(path),
            seen_mounted: BTreeSet::new(),
        }
    }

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
        for uuid in &plan.forget {
            changed |= self.forget(uuid);
        }
        for uuid in &plan.remember {
            changed |= self.remember(uuid);
        }
        self.seen_mounted = devices
            .iter()
            .filter(|d| d.removable && d.mounted)
            .map(|d| d.uuid.clone())
            .collect();
        changed
    }
}

/// Decides the mounts, remembers and forgets for one pass. Pure: no udisks, no filesystem access.
#[must_use]
pub fn plan(memory: &Memory, devices: &[Device]) -> Plan {
    let mut plan = Plan::default();
    for device in devices
        .iter()
        .filter(|d| d.removable && valid_uuid(&d.uuid))
    {
        let known = memory.known.contains(&device.uuid);
        if device.mounted {
            if !known && !plan.remember.contains(&device.uuid) {
                plan.remember.push(device.uuid.clone());
            }
        } else if known {
            if memory.seen_mounted.contains(&device.uuid) {
                if !plan.forget.contains(&device.uuid) {
                    plan.forget.push(device.uuid.clone());
                }
            } else if !plan.mount.contains(&device.block) {
                plan.mount.push(device.block.clone());
            }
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

/// Upper bound for one `udisksctl` call. udisks2 can block while a filesystem is flushed, but a
/// remount pass holds the shared state mutex, so a hung child must not stall the worker forever.
pub const UDISKS_TIMEOUT: Duration = Duration::from_secs(60);
/// Child output kept in memory. Bytes past it are discarded, not left unread, so the child never
/// blocks on a full pipe.
const CHILD_OUTPUT_CAP: u64 = 64 * 1024;

fn drain_pipe<R: Read + Send + 'static>(mut pipe: R) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = (&mut pipe).take(CHILD_OUTPUT_CAP).read_to_end(&mut buffer);
        let _ = io::copy(&mut pipe, &mut io::sink());
        buffer
    })
}

/// Waits at most `timeout` for the waiter thread's answer. On timeout `kill` is sent once and the
/// call returns at once: a child in uninterruptible sleep ignores SIGKILL until its I/O ends, and
/// the waiter thread reaps it then. Waiting for that reap here would stall the caller as long as
/// the device hangs.
fn wait_bounded(
    program: &str,
    receiver: &mpsc::Receiver<io::Result<std::process::ExitStatus>>,
    timeout: Duration,
    kill: impl FnOnce(),
) -> Result<std::process::ExitStatus, String> {
    match receiver.recv_timeout(timeout) {
        Ok(Ok(status)) => Ok(status),
        Ok(Err(error)) => Err(format!("{program} wait failed: {error}")),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            kill();
            Err(format!("{program} timed out after {} s", timeout.as_secs()))
        }
        Err(error) => Err(format!("{program} wait failed: {error}")),
    }
}

/// Runs `program args` and waits at most `timeout`. On timeout the child is killed and the waiter
/// thread reaps it. Both pipes are drained on their own threads, so a chatty child cannot block on
/// a full pipe.
pub fn run_bounded(program: &str, args: &[String], timeout: Duration) -> Result<Output, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{program} unavailable: {error}"))?;
    let stdout = child.stdout.take().map(drain_pipe);
    let stderr = child.stderr.take().map(drain_pipe);
    let pidfd = match rustix::process::pidfd_open(
        rustix::process::Pid::from_child(&child),
        rustix::process::PidfdFlags::empty(),
    ) {
        Ok(pidfd) => pidfd,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program} wait failed: {error}"));
        }
    };
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(child.wait());
    });
    let status = wait_bounded(program, &receiver, timeout, || {
        let _ = rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::KILL);
    })?;
    let collect = |handle: Option<thread::JoinHandle<Vec<u8>>>| {
        handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default()
    };
    Ok(Output {
        status,
        stdout: collect(stdout),
        stderr: collect(stderr),
    })
}

/// Runs `udisksctl` for one device operation. Returns trimmed stdout on success, a bounded stderr message on failure.
/// Callers run this on a worker thread: the wait is bounded by [`UDISKS_TIMEOUT`].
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
        Err(bounded_message(&String::from_utf8_lossy(&output.stderr)))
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

/// One remount pass: reloads the state file (the explorer may have forgotten a UUID since the last
/// pass), applies the plan, saves when it changed, and asks udisks2 to mount what the plan lists.
/// Blocks on udisks2, so it runs on a background thread only.
pub fn remount_pass(memory: &Mutex<Memory>) {
    let Ok(mut memory) = memory.lock() else {
        return;
    };
    let path = state_path();
    memory.known = load(&path);
    let mountinfo = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let devices = removable_devices(
        &uuid_blocks(&by_uuid_dir()),
        &mounted_block_devices(&mountinfo),
        is_removable,
    );
    let plan = plan(&memory, &devices);
    if memory.apply(&plan, &devices)
        && let Err(error) = save(&path, &memory.known)
    {
        eprintln!(
            "removable-mounts: saving {} failed: {error}",
            path.display()
        );
    }
    for block in &plan.mount {
        let result = udisks_action("mount", &format!("/dev/{block}"));
        if let Some(line) = mount_failure_line(block, &result) {
            eprintln!("{line}");
        }
    }
}

/// The log line for a failed auto-mount, or None when it succeeded. A failed mount never sets
/// `seen_mounted`, so the next pass retries it.
fn mount_failure_line(block: &str, result: &Result<String, String>) -> Option<String> {
    result
        .as_ref()
        .err()
        .map(|error| format!("removable-mounts: mount /dev/{block} failed: {error}"))
}

/// The session's removable-media worker. It runs one remount pass at start, then one per settled
/// device change, so remembered drives come back without the explorer open.
pub struct RemovableMountWorker {
    _watch: Option<DeviceWatch>,
}

impl RemovableMountWorker {
    #[must_use]
    pub fn start() -> Self {
        let memory = Arc::new(Mutex::new(Memory::load(&state_path())));
        let initial = Arc::clone(&memory);
        let _ = thread::Builder::new()
            .name("removable-mounts".into())
            .spawn(move || {
                background::lower_current_thread();
                remount_pass(&initial);
            });
        // The notify closure runs on the device-watch thread; lowering is idempotent and rare.
        let watch = DeviceWatch::spawn(move || {
            background::lower_current_thread();
            remount_pass(&memory);
        })
        .ok();
        Self { _watch: watch }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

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
                forget: vec![],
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
    fn unmount_while_present_is_respected_and_forgotten() {
        let plan = plan(
            &memory(&["abc"], &["abc"]),
            &[device("abc", "sdb1", true, false)],
        );
        assert_eq!(plan.forget, vec!["abc".to_owned()]);
        assert_eq!(plan.mount.len(), 0);
    }

    #[test]
    fn unknown_and_internal_devices_are_never_touched() {
        let devices = [
            device("new", "sdc1", true, false),
            device("int", "nvme0n1p6", false, false),
        ];
        let plan = plan(&memory(&["int"], &[]), &devices);
        assert_eq!(plan, Plan::default());
    }

    #[test]
    fn explicit_eject_forgets_so_reinsertion_does_not_mount() {
        let mut state = memory(&["abc"], &["abc"]);
        assert!(state.forget("abc"));
        let plan = plan(&state, &[device("abc", "sdb1", true, false)]);
        assert_eq!(plan, Plan::default());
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
    fn failed_auto_mount_is_reported_and_successful_one_is_not() {
        assert_eq!(
            mount_failure_line("sdb1", &Err("udisksctl unavailable".into())),
            Some("removable-mounts: mount /dev/sdb1 failed: udisksctl unavailable".to_owned())
        );
        assert_eq!(mount_failure_line("sdb1", &Ok("Mounted".into())), None);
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
        assert_eq!(load(&path), vec!["abc-123".to_owned()]);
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
    fn wait_bounded_returns_at_the_bound_when_the_child_is_never_reaped() {
        // The sender stays alive and silent: a waiter stuck on a child in D state that ignores
        // SIGKILL.
        let (sender, receiver) = mpsc::channel::<io::Result<std::process::ExitStatus>>();
        let mut killed = false;
        let started = Instant::now();
        let error = wait_bounded("stuck", &receiver, Duration::from_millis(50), || {
            killed = true;
        })
        .expect_err("a silent waiter must time out");
        assert!(error.contains("timed out"), "{error}");
        assert!(killed, "the kill is sent before the call returns");
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(sender);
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
}
