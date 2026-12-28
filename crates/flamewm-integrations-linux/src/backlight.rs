//! Panel backlight source for the brightness media keys and the brightness OSD.
//!
//! Reading is sysfs-owned (`/sys/class/backlight`). Writing prefers
//! `org.freedesktop.login1.Session.SetBrightness`, which is the only permitted path for an
//! unprivileged session on a stock host, and falls back to a direct sysfs write for hosts
//! where the device itself is writable. Brightness is read on demand, so no D-Bus signal
//! subscription or reactor watch is opened.

use std::cell::Cell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dbus::{Message, MessageType};
use flamewm_api::system::{BrightnessSnapshot, ServiceAvailability};
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_dbus_reactor::{BusKind, BusPump, MessageDisposition};

pub const BACKLIGHT_ROOT: &str = "/sys/class/backlight";
pub const LOGIND_SERVICE: &str = "org.freedesktop.login1";
pub const LOGIND_SESSION_PATH: &str = "/org/freedesktop/login1/session/auto";
pub const LOGIND_SESSION_INTERFACE: &str = "org.freedesktop.login1.Session";
pub const LOGIND_TIMEOUT: Duration = Duration::from_secs(2);

/// One in-flight `SetBrightness` call. The serial identifies the reply that completes it; the raw
/// value and deadline let a rejected or unanswered call fall back to the direct sysfs write.
struct PendingWrite {
    device: String,
    raw: u32,
    generation: u64,
    /// Ordering within one generation, so a burst of same-generation keys still accumulates.
    seq: u64,
    deadline: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklightDevice {
    pub name: String,
    /// `/sys/class/backlight/<name>/type`; `raw` marks a hardware-driven panel.
    pub kind: String,
    pub max_brightness: u32,
}

/// Picks the panel device: `type == "raw"` wins over any other type, else the first entry.
#[must_use]
pub fn select_device(devices: &[BacklightDevice]) -> Option<&BacklightDevice> {
    devices
        .iter()
        .find(|device| device.kind == "raw")
        .or_else(|| devices.first())
}

/// Backlight percentage from a raw sysfs value, rounded and clamped to `0..=100`.
/// A zero maximum (device without a scale) reports 0.
#[must_use]
pub fn percent_from_raw(raw: u32, max: u32) -> u8 {
    if max == 0 {
        return 0;
    }
    let max = u64::from(max);
    let raw = u64::from(raw).min(max);
    let percent = (raw * 100 + max / 2) / max;
    percent.min(100) as u8
}

/// Raw sysfs value for a percentage, rounded to the nearest step and clamped to `max`.
/// A zero maximum (device without a scale) writes 0.
#[must_use]
pub fn raw_from_percent(percent: u8, max: u32) -> u32 {
    if max == 0 {
        return 0;
    }
    let max = u64::from(max);
    let raw = (u64::from(percent.min(100)) * max + 50) / 100;
    raw.min(max) as u32
}

/// Owns the discovered panel device and the `logind` write connection.
pub struct BacklightProvider {
    pump: Option<BusPump>,
    root: PathBuf,
    device: Option<BacklightDevice>,
    snapshot: BrightnessSnapshot,
    /// Set for one media-key action: `set_percent` queues the call on the reactor-driven bus
    /// instead of blocking the input path until logind answers.
    queued: Cell<bool>,
    /// Generation observed once by the input path, consumed by the next `set_percent` fence.
    observed_generation: Cell<Option<u64>>,
    /// Calls awaiting a reply, by D-Bus serial.
    pending: HashMap<u32, PendingWrite>,
    /// A queued write finished; the loop must re-read the device and publish the final level.
    completed: Cell<bool>,
    wake_armed: Cell<bool>,
    /// Highest (generation, sequence) already completed; fences late or out-of-order replies.
    completed_rank: Option<(u64, u64)>,
    next_seq: u64,
    /// Target percent of the newest queued write, used as the step base until it completes.
    last_queued: Cell<Option<u8>>,
    timer_armed: Cell<bool>,
}

impl BacklightProvider {
    /// An absent backlight device, system bus, or both degrades to `Unavailable`; the desktop
    /// keeps running and the brightness keys become no-ops.
    #[must_use]
    pub fn connect() -> Self {
        Self::at(Path::new(BACKLIGHT_ROOT).to_path_buf())
    }

    /// No signal subscription exists for brightness, so there is no watch to open.
    pub fn start(&mut self) {}

    /// Nothing to release; the last observation is kept so a restart does not churn the fence.
    pub fn stop(&mut self) {}

    /// Reads the current device state. The generation advances only when the observed state
    /// (availability, percent) changes, so repeated reads stay fence-stable.
    pub fn snapshot(&mut self) -> BrightnessSnapshot {
        let observed = self.observe();
        if (observed.availability, observed.percent)
            != (self.snapshot.availability, self.snapshot.percent)
        {
            self.snapshot.generation = self.snapshot.generation.saturating_add(1);
        }
        self.snapshot.availability = observed.availability;
        self.snapshot.percent = observed.percent;
        self.snapshot
    }

    /// Writes `percent` through `logind`, falling back to sysfs; the error is returned only
    /// when both paths fail. `generation` must match the last observation. In queued mode the
    /// logind call is sent without waiting; the reactor drains the reply and completes the write.
    pub fn set_percent(&mut self, percent: u8, generation: u64) -> FlameResult<()> {
        // The media key already observed the device; fence against that observation instead of
        // reading sysfs a second time on the input path.
        let current = self
            .observed_generation
            .take()
            .unwrap_or_else(|| self.snapshot().generation);
        if generation != current {
            return Err(FlameError::stale("stale backlight generation"));
        }
        let Some(device) = self.device.as_ref() else {
            return Err(FlameError::unavailable("no backlight device is present"));
        };
        let name = device.name.clone();
        let raw = raw_from_percent(percent, device.max_brightness);
        if self.queued.get() {
            return self.queue_logind(&name, raw, percent, generation);
        }
        let logind_error = match self.write_logind(&name, raw) {
            Ok(()) => return Ok(()),
            Err(error) => error.message,
        };
        let Err(sysfs_error) = write_sysfs(&self.root, &name, raw) else {
            return Ok(());
        };
        Err(FlameError::unavailable(format!(
            "backlight write failed: logind: {logind_error}; sysfs: {}",
            sysfs_error.message
        )))
    }

    /// `set_percent` with the logind call queued on the reactor bus, so a caller on the compositor
    /// loop never waits on logind (up to [`LOGIND_TIMEOUT`]). A failed queue still falls back to sysfs.
    pub fn set_percent_queued(&mut self, percent: u8, generation: u64) -> FlameResult<()> {
        self.queued.set(true);
        let result = self.set_percent(percent, generation);
        self.queued.set(false);
        result
    }

    /// Enables reactor-driven writes for one input-path action.
    pub fn set_queued(&self, queued: bool) {
        self.queued.set(queued);
    }

    /// Reuses the generation already read on the input path, avoiding a second sysfs read.
    pub fn set_observed_generation(&self, generation: u64) {
        self.observed_generation.set(Some(generation));
    }

    pub fn clear_observed_generation(&self) {
        self.observed_generation.set(None);
    }

    /// System-bus fd the compositor watches for `SetBrightness` replies. `None` once the bus is
    /// disconnected: a dead fd reads as EOF forever, so the watch must be removed, not re-armed.
    #[must_use]
    pub fn bus_fd(&self) -> Option<RawFd> {
        self.pump
            .as_ref()
            .filter(|pump| pump.is_connected())
            .and_then(|pump| pump.watch().ok())
            .map(|watch| watch.fd)
    }

    pub fn wake_armed(&self) -> bool {
        self.wake_armed.get()
    }

    pub fn mark_wake_armed(&self) {
        self.wake_armed.set(true);
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Absolute deadline of the oldest queued call, for an absolute-deadline reactor timer.
    pub fn earliest_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|write| write.deadline).min()
    }

    /// Target of the newest queued write; the next key steps from it until the writes complete.
    pub fn queued_target(&self) -> Option<u8> {
        self.last_queued.get().filter(|_| self.has_pending())
    }

    /// Claims the single timeout source; released when it drops with no writes left.
    pub fn claim_timer(&self) -> bool {
        !self.timer_armed.replace(true)
    }

    pub fn release_timer(&self) {
        self.timer_armed.set(false);
    }

    /// Consumes the "a queued write finished" flag exactly once.
    pub fn take_completed(&self) -> bool {
        self.completed.replace(false)
    }

    /// True while a late or out-of-order reply must not overwrite a newer completed level.
    fn fallback_allowed(completed: Option<(u64, u64)>, generation: u64, seq: u64) -> bool {
        completed.is_none_or(|done| (generation, seq) > done)
    }

    /// Records one queued call with a monotonic sequence, shared by production and test seams.
    fn record_pending(
        &mut self,
        serial: u32,
        device: &str,
        raw: u32,
        percent: u8,
        generation: u64,
    ) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.pending.insert(
            serial,
            PendingWrite {
                device: device.to_owned(),
                raw,
                generation,
                seq,
                deadline: Instant::now() + LOGIND_TIMEOUT,
            },
        );
        self.last_queued.set(Some(percent));
    }

    /// A direct sysfs write is the newest completion: fence older pending writes from rewriting it.
    fn finish_direct(&mut self, generation: u64) {
        let rank = (generation, self.next_seq);
        self.next_seq += 1;
        self.completed_rank = Some(self.completed_rank.map_or(rank, |done| done.max(rank)));
        self.last_queued.set(None);
        self.completed.set(true);
    }

    /// Queues `SetBrightness` on the reactor-driven bus. If the call cannot even be queued, fall
    /// back to sysfs in this turn so a media key is never lost.
    fn queue_logind(
        &mut self,
        device: &str,
        raw: u32,
        percent: u8,
        generation: u64,
    ) -> FlameResult<()> {
        let Some(pump) = self.pump.as_ref() else {
            let sysfs = write_sysfs(&self.root, device, raw);
            self.finish_direct(generation);
            return sysfs.map_err(|error| {
                FlameError::unavailable(format!(
                    "backlight write failed: logind: system bus is unavailable; sysfs: {}",
                    error.message
                ))
            });
        };
        let call = Message::new_method_call(
            LOGIND_SERVICE,
            LOGIND_SESSION_PATH,
            LOGIND_SESSION_INTERFACE,
            "SetBrightness",
        )
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
        .append3("backlight", device.to_owned(), raw);
        match pump.send(call) {
            Ok(serial) => {
                self.record_pending(serial, device, raw, percent, generation);
                Ok(())
            }
            Err(error) => {
                let sysfs = write_sysfs(&self.root, device, raw);
                self.finish_direct(generation);
                sysfs.map_err(|sysfs_error| {
                    FlameError::unavailable(format!(
                        "backlight write failed: logind: {}; sysfs: {}",
                        error.message, sysfs_error.message
                    ))
                })
            }
        }
    }

    /// Drains queued-write replies. A rejected call retries through sysfs; unanswered calls are
    /// expired by the loop's timeout. The last completion flags the final level for publication.
    /// Always reads the bus, even with nothing pending: an fd the reactor sees readable but nobody
    /// drains is re-reported on every turn, which spins the compositor.
    pub fn drain_reply(&mut self) {
        let had_pending = !self.pending.is_empty();
        let mut errors: Option<Vec<String>> = None;
        let mut completed = self.completed_rank;
        if let Some(pump) = self.pump.as_ref() {
            let mut pending = std::mem::take(&mut self.pending);
            let root = &self.root;
            let _ = pump.on_ready(|message| {
                let Some(serial) = message.get_reply_serial() else {
                    return MessageDisposition::Unhandled;
                };
                let Some(write) = pending.remove(&serial) else {
                    return MessageDisposition::Unhandled;
                };
                if message.msg_type() != MessageType::MethodReturn
                    && Self::fallback_allowed(completed, write.generation, write.seq)
                {
                    let detail = message
                        .read1::<String>()
                        .unwrap_or_else(|_| "logind rejected SetBrightness".to_owned());
                    if let Err(error) = write_sysfs(root, &write.device, write.raw) {
                        Self::note_error(
                            &mut errors,
                            format!(
                                "backlight write failed: logind: {detail}; sysfs: {}",
                                error.message
                            ),
                        );
                    }
                }
                let rank = (write.generation, write.seq);
                completed = Some(completed.map_or(rank, |done| done.max(rank)));
                MessageDisposition::Handled
            });
            self.pending = pending;
        }
        self.expire(Instant::now(), &mut errors, &mut completed);
        self.completed_rank = completed;
        if let Some(errors) = errors {
            for error in errors {
                eprintln!("flamewm-wayland: {error}");
            }
        }
        if had_pending && self.pending.is_empty() {
            self.completed.set(true);
            self.last_queued.set(None);
        }
    }

    /// Allocates the error list only when a write actually failed.
    fn note_error(errors: &mut Option<Vec<String>>, message: String) {
        errors.get_or_insert_with(Vec::new).push(message);
    }

    /// Applies the sysfs fallback for calls that outlived their reply deadline.
    fn expire(
        &mut self,
        now: Instant,
        errors: &mut Option<Vec<String>>,
        completed: &mut Option<(u64, u64)>,
    ) {
        // Most reply wakes are not deadline wakes: skip building and sorting an overdue list.
        if self
            .earliest_deadline()
            .is_none_or(|deadline| deadline > now)
        {
            return;
        }
        let mut overdue = self
            .pending
            .iter()
            .filter(|(_, write)| write.deadline <= now)
            .map(|(&serial, write)| (write.deadline, serial))
            .collect::<Vec<_>>();
        // Oldest first, so a rapid burst settles on the newest requested level.
        overdue.sort_unstable();
        for (_, serial) in overdue {
            let Some(write) = self.pending.remove(&serial) else {
                continue;
            };
            if Self::fallback_allowed(*completed, write.generation, write.seq)
                && let Err(error) = write_sysfs(&self.root, &write.device, write.raw)
            {
                Self::note_error(
                    errors,
                    format!("backlight write timed out; sysfs: {}", error.message),
                );
            }
            let rank = (write.generation, write.seq);
            *completed = Some((*completed).map_or(rank, |done| done.max(rank)));
        }
    }

    fn at(root: PathBuf) -> Self {
        let mut provider = Self {
            pump: BusPump::connect(BusKind::System).ok(),
            device: discover(&root),
            root,
            snapshot: BrightnessSnapshot::default(),
            queued: Cell::new(false),
            observed_generation: Cell::new(None),
            pending: HashMap::new(),
            completed: Cell::new(false),
            wake_armed: Cell::new(false),
            completed_rank: None,
            next_seq: 0,
            last_queued: Cell::new(None),
            timer_armed: Cell::new(false),
        };
        provider.snapshot = provider.observe();
        provider
    }

    fn observe(&self) -> BrightnessSnapshot {
        let observed = match &self.device {
            Some(device) => {
                read_u32_bounded(&brightness_path(&self.root, &device.name)).map(|raw| {
                    (
                        ServiceAvailability::Available,
                        percent_from_raw(raw, device.max_brightness),
                    )
                })
            }
            None => None,
        };
        let (availability, percent) = observed.unwrap_or((ServiceAvailability::Unavailable, 0));
        BrightnessSnapshot {
            availability,
            generation: self.snapshot.generation,
            percent,
        }
    }

    /// `Session.SetBrightness(s interface, s device, u value)` on the auto session object.
    fn write_logind(&self, device: &str, raw: u32) -> FlameResult<()> {
        let Some(pump) = self.pump.as_ref() else {
            return Err(FlameError::unavailable("system bus is unavailable"));
        };
        let call = Message::new_method_call(
            LOGIND_SERVICE,
            LOGIND_SESSION_PATH,
            LOGIND_SESSION_INTERFACE,
            "SetBrightness",
        )
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?
        .append3("backlight", device.to_owned(), raw);
        pump.send_with_reply(call, LOGIND_TIMEOUT)?;
        Ok(())
    }
}

fn brightness_path(root: &Path, device: &str) -> PathBuf {
    root.join(device).join("brightness")
}

/// Discovers the panel device. Entries are sorted first because `read_dir` order is arbitrary
/// and the "first device" tie-break must be stable across runs.
fn discover(root: &Path) -> Option<BacklightDevice> {
    let mut names = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect::<Vec<_>>();
    names.sort();
    let devices = names
        .iter()
        .filter_map(|name| {
            let dir = root.join(name);
            let max_brightness: u32 = read_text(&dir.join("max_brightness"))?.parse().ok()?;
            // A zero range cannot be scaled: a percent write would set the panel to 0 (dark).
            if max_brightness == 0 {
                return None;
            }
            Some(BacklightDevice {
                name: name.clone(),
                kind: read_text(&dir.join("type"))?,
                max_brightness,
            })
        })
        .collect::<Vec<_>>();
    select_device(&devices).cloned()
}

fn read_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// Largest brightness attribute accepted. A `u32` in decimal plus a newline is at most 11 bytes,
/// so a longer read cannot parse and is treated as unreadable.
const BRIGHTNESS_BUF_LEN: usize = 32;

/// Parses a sysfs `u32` attribute through a stack buffer. `observe` runs on every reactor turn,
/// so this avoids the `String` allocations of `read_to_string` plus `to_owned`.
fn read_u32_bounded(path: &Path) -> Option<u32> {
    let mut file = File::open(path).ok()?;
    let mut buf = [0u8; BRIGHTNESS_BUF_LEN];
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    if filled == buf.len() {
        return None;
    }
    std::str::from_utf8(&buf[..filled])
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn write_sysfs(root: &Path, device: &str, raw: u32) -> FlameResult<()> {
    let path = brightness_path(root, device);
    std::fs::write(&path, raw.to_string()).map_err(|error| {
        FlameError::unavailable(format!("cannot write {}: {error}", path.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, kind: &str, max_brightness: u32) -> BacklightDevice {
        BacklightDevice {
            name: name.to_owned(),
            kind: kind.to_owned(),
            max_brightness,
        }
    }

    #[test]
    fn raw_sysfs_device_is_preferred_over_firmware_or_platform() {
        let firmware = device("acpi_video0", "firmware", 100);
        let raw = device("intel_backlight", "raw", 48_000);
        let platform = device("amdgpu_bl0", "platform", 255);
        assert_eq!(
            select_device(&[firmware.clone(), raw.clone(), platform.clone()])
                .map(|d| d.name.clone()),
            Some(raw.name)
        );
        assert_eq!(
            select_device(&[firmware, platform]).map(|d| d.name.clone()),
            Some("acpi_video0".to_owned())
        );
        assert_eq!(select_device(&[]), None);
    }

    #[test]
    fn percent_and_raw_round_trip_on_the_panel_scale() {
        assert_eq!(percent_from_raw(0, 48_000), 0);
        assert_eq!(percent_from_raw(33_600, 48_000), 70);
        assert_eq!(percent_from_raw(48_000, 48_000), 100);
        assert_eq!(raw_from_percent(0, 48_000), 0);
        assert_eq!(raw_from_percent(70, 48_000), 33_600);
        assert_eq!(raw_from_percent(100, 48_000), 48_000);
        for percent in 0..=100 {
            assert_eq!(
                percent_from_raw(raw_from_percent(percent, 48_000), 48_000),
                percent
            );
        }
    }

    #[test]
    fn percent_and_raw_are_clamped_and_a_zero_maximum_is_zero() {
        assert_eq!(percent_from_raw(99_999, 48_000), 100);
        assert_eq!(raw_from_percent(200, 48_000), 48_000);
        assert_eq!(percent_from_raw(7, 0), 0);
        assert_eq!(raw_from_percent(7, 0), 0);
        assert_eq!(percent_from_raw(1, 1), 100);
        assert_eq!(raw_from_percent(100, 1), 1);
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flamewm-backlight-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn panel(root: &Path, name: &str, kind: &str, max: u32, raw: u32) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("device dir");
        std::fs::write(dir.join("type"), kind).expect("type");
        std::fs::write(dir.join("max_brightness"), max.to_string()).expect("max");
        std::fs::write(dir.join("brightness"), raw.to_string()).expect("brightness");
    }

    #[test]
    fn generation_advances_only_when_the_observed_percent_changes() {
        let root = scratch("generation");
        panel(&root, "intel_backlight", "raw", 48_000, 24_000);
        let mut provider = BacklightProvider::at(root.clone());
        let first = provider.snapshot();
        assert_eq!(first.availability, ServiceAvailability::Available);
        assert_eq!(first.percent, 50);
        assert_eq!(first.generation, 0);
        assert_eq!(provider.snapshot().generation, 0);

        std::fs::write(root.join("intel_backlight").join("brightness"), "36000").expect("write");
        let changed = provider.snapshot();
        assert_eq!(changed.percent, 75);
        assert_eq!(changed.generation, 1);
        assert_eq!(provider.snapshot().generation, 1);
    }

    #[test]
    fn absent_device_is_unavailable_and_rejects_a_write() {
        let root = scratch("absent");
        let mut provider = BacklightProvider::at(root);
        assert_eq!(
            provider.snapshot().availability,
            ServiceAvailability::Unavailable
        );
        let generation = provider.snapshot().generation;
        let error = provider
            .set_percent(40, generation)
            .expect_err("no device must refuse the write");
        assert_eq!(error.code, ErrorCode::Unavailable);
    }

    #[test]
    fn stale_generation_is_rejected_before_any_write() {
        let root = scratch("stale");
        panel(&root, "intel_backlight", "raw", 48_000, 24_000);
        let mut provider = BacklightProvider::at(root.clone());
        let generation = provider.snapshot().generation;
        let error = provider
            .set_percent(10, generation + 1)
            .expect_err("stale generation must be fenced");
        assert_eq!(error.code, ErrorCode::StaleRevision);
        assert_eq!(
            std::fs::read_to_string(root.join("intel_backlight").join("brightness"))
                .expect("brightness"),
            "24000"
        );
    }

    #[test]
    fn sysfs_fallback_writes_the_scaled_raw_value_when_logind_is_unavailable() {
        let root = scratch("fallback");
        panel(&root, "intel_backlight", "raw", 48_000, 24_000);
        let mut provider = BacklightProvider {
            pump: None,
            device: discover(&root),
            root: root.clone(),
            snapshot: BrightnessSnapshot::default(),
            queued: Cell::new(false),
            observed_generation: Cell::new(None),
            pending: HashMap::new(),
            completed: Cell::new(false),
            wake_armed: Cell::new(false),
            completed_rank: None,
            next_seq: 0,
            last_queued: Cell::new(None),
            timer_armed: Cell::new(false),
        };
        let generation = provider.snapshot().generation;
        provider.set_percent(20, generation).expect("sysfs write");
        assert_eq!(
            std::fs::read_to_string(root.join("intel_backlight").join("brightness"))
                .expect("brightness"),
            "9600"
        );
        assert_eq!(provider.snapshot().percent, 20);
    }

    /// A silent `org.freedesktop.login1` on a private bus stands in for a slow system bus. The
    /// queued call must return to the input path before any reply, and the loop-driven deadline
    /// must still put the requested level on the device.
    #[test]
    fn queued_write_does_not_block_dispatch_and_applies_the_final_state() {
        use std::io::BufRead;
        use std::process::{Command, Stdio};

        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon must be installed for the slow-bus test");
        let mut out = std::io::BufReader::new(daemon.stdout.take().expect("piped stdout"));
        let mut line = String::new();
        out.read_line(&mut line).expect("private bus address");
        let address = line.trim().to_owned();
        let silent = BusPump::connect_address(&address).expect("silent service bus");
        silent.own_name(LOGIND_SERVICE).expect("own logind name");

        let root = scratch("slow-bus");
        panel(&root, "intel_backlight", "raw", 48_000, 24_000);
        let mut provider = BacklightProvider::at(root.clone());
        provider.pump = Some(BusPump::connect_address(&address).expect("client bus"));
        let generation = provider.snapshot().generation;
        provider.set_queued(true);
        let started = Instant::now();
        provider
            .set_percent(75, generation)
            .expect("queued call returns before a reply");
        assert!(
            started.elapsed() < LOGIND_TIMEOUT,
            "dispatch waited for the silent bus"
        );
        let deadline = provider
            .earliest_deadline()
            .expect("queued call carries its own absolute deadline");
        assert!(
            deadline > Instant::now(),
            "deadline is absolute, not relative"
        );
        assert_eq!(provider.queued_target(), Some(75));
        let device_brightness = || {
            std::fs::read_to_string(root.join("intel_backlight").join("brightness"))
                .expect("brightness")
        };
        assert_eq!(device_brightness(), "24000", "no write before completion");
        for write in provider.pending.values_mut() {
            write.deadline = Instant::now();
        }
        provider.drain_reply();
        assert!(
            provider.take_completed(),
            "the deadline completes the write"
        );
        assert_eq!(provider.snapshot().percent, 75);
        assert_eq!(device_brightness(), "36000");
        assert_eq!(provider.queued_target(), None);
        assert_eq!(provider.earliest_deadline(), None);
        let _ = daemon.kill();
        let _ = daemon.wait();
    }

    #[test]
    fn rapid_keys_queue_new_targets_and_settle_on_the_last_one() {
        let root = scratch("rapid");
        panel(&root, "intel_backlight", "raw", 48_000, 24_000);
        // No pump: the deterministic seam queues synthetic calls and lets the same expiry path
        // apply both fallbacks, exactly as a slow or rejecting logind would.
        let mut provider = BacklightProvider {
            pump: None,
            device: discover(&root),
            root: root.clone(),
            snapshot: BrightnessSnapshot::default(),
            queued: Cell::new(true),
            observed_generation: Cell::new(None),
            pending: HashMap::new(),
            completed: Cell::new(false),
            wake_armed: Cell::new(false),
            completed_rank: None,
            next_seq: 0,
            last_queued: Cell::new(None),
            timer_armed: Cell::new(false),
        };
        let generation = provider.snapshot().generation;
        provider.record_pending(
            1,
            "intel_backlight",
            raw_from_percent(45, 48_000),
            45,
            generation,
        );
        provider.record_pending(
            2,
            "intel_backlight",
            raw_from_percent(65, 48_000),
            65,
            generation,
        );
        assert_eq!(provider.queued_target(), Some(65));
        assert!(provider.earliest_deadline().is_some());
        for serial in [1, 2] {
            provider
                .pending
                .get_mut(&serial)
                .expect("queued call")
                .deadline = Instant::now();
        }
        provider.drain_reply();
        assert_eq!(provider.snapshot().percent, 65);
        assert_eq!(
            std::fs::read_to_string(root.join("intel_backlight").join("brightness"))
                .expect("brightness"),
            "31200"
        );
    }

    #[test]
    fn a_direct_write_fences_an_older_pending_fallback() {
        let root = scratch("direct-fence");
        panel(&root, "intel_backlight", "raw", 48_000, 24_000);
        let mut provider = BacklightProvider {
            pump: None,
            device: discover(&root),
            root: root.clone(),
            snapshot: BrightnessSnapshot::default(),
            queued: Cell::new(true),
            observed_generation: Cell::new(None),
            pending: HashMap::new(),
            completed: Cell::new(false),
            wake_armed: Cell::new(false),
            completed_rank: None,
            next_seq: 0,
            last_queued: Cell::new(None),
            timer_armed: Cell::new(false),
        };
        let generation = provider.snapshot().generation;
        provider.record_pending(
            1,
            "intel_backlight",
            raw_from_percent(45, 48_000),
            45,
            generation,
        );
        provider.set_observed_generation(generation);
        provider
            .set_percent(65, generation)
            .expect("direct sysfs write");
        let brightness = || {
            std::fs::read_to_string(root.join("intel_backlight").join("brightness"))
                .expect("brightness")
        };
        assert_eq!(brightness(), "31200");
        assert_eq!(provider.queued_target(), None);
        provider.pending.get_mut(&1).expect("older call").deadline = Instant::now();
        provider.drain_reply();
        assert_eq!(
            brightness(),
            "31200",
            "an older write must not overwrite the new level"
        );
    }

    #[test]
    fn a_late_error_reply_cannot_overwrite_a_newer_completed_level() {
        assert!(BacklightProvider::fallback_allowed(None, 4, 1));
        assert!(!BacklightProvider::fallback_allowed(Some((6, 1)), 4, 9));
        assert!(!BacklightProvider::fallback_allowed(Some((6, 3)), 6, 2));
        assert!(BacklightProvider::fallback_allowed(Some((6, 2)), 6, 3));
        assert!(BacklightProvider::fallback_allowed(Some((4, 9)), 6, 1));
    }
}
