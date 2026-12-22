//! Sysfs `power_supply` source for the taskbar battery indicator.
//!
//! This is the first-class battery source. It reads plain attribute files under
//! `/sys/class/power_supply` and needs neither `UPower` nor a system bus, so a minimal
//! install (or a `UPower` that is absent or down) still shows the battery. Only `type=Battery`
//! entries count, and `scope=Device` entries (HID mice, keyboards) are skipped.
//!
//! Percentage comes from the first field that exists: `capacity`, then `energy_now/energy_full`
//! (uWh), then `charge_now/charge_full` (uAh, common on Bay Trail ACPI batteries), then the coarse
//! `capacity_level` word. Each field is optional; nothing is fabricated when none is readable.

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flamewm_api::system::{PowerSnapshot, PowerState, ServiceAvailability};

use crate::power::power_rate_mw;

/// Kernel power-supply class root.
pub const POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";

/// Fallback sysfs cadence. The compositor reads sysfs on each kernel `power_supply` uevent
/// (`device_watch::drain_kernel_events`), so this timer only matters on hosts without netlink.
/// One minute keeps that fallback at one wakeup per minute. Never shorter than 30 s.
pub const POLL_INTERVAL: Duration = Duration::from_secs(60);

/// Fallback cadence while a system battery reports `Full` (on AC, charge complete). Nothing moves
/// until the cable or the charge changes, and a change there also reaches the uevent source, so the
/// timer can wait five minutes without a visible lag on hosts that have netlink.
pub const POLL_INTERVAL_AC_FULL: Duration = Duration::from_secs(300);

/// A battery that reads as absent is held for one poll before the indicator hides, so a transient
/// `present=0` during an ACPI re-probe does not flicker the tray.
const ABSENT_READS_TO_HIDE: u8 = 2;

/// Largest attribute read. Sysfs `show` callbacks write at most one page (4 KiB), so a whole
/// attribute always fits and the bounded read matches `read_to_string` byte for byte.
const ATTR_BUF_LEN: usize = 4096;

/// Upper bound on how long the battery directory listing is reused. Battery removal is caught
/// on the next poll by a directory check; this bound only catches a hot-added battery, and a
/// kernel uevent can force an earlier re-list with [`SysfsPower::invalidate_listing`].
const LISTING_MAX_AGE: Duration = Duration::from_secs(300);

/// One system battery as read from its attribute files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Battery {
    percent: Option<u8>,
    state: PowerState,
    /// Instantaneous drain or charge in microwatts (`power_now`), when the kernel reports it.
    power_uw: Option<u64>,
}

/// Reads the snapshot under `root`. A missing or unreadable root is `Unavailable`; a readable root
/// with no system battery is `Available` and not present (AC-only desktop).
#[must_use]
pub fn read_power_supply(root: &Path) -> PowerSnapshot {
    let mut reader = AttrReader::new();
    let Some(dirs) = list_batteries(root, &mut reader) else {
        return unavailable();
    };
    let mut batteries = Vec::new();
    read_listed(&mut reader, &dirs, &mut batteries)
}

fn unavailable() -> PowerSnapshot {
    PowerSnapshot {
        available: ServiceAvailability::Unavailable,
        ..PowerSnapshot::default()
    }
}

/// Lists the system battery directories under `root`, sorted, once. `None` when the root cannot
/// be read. The sort gives BAT0 before BAT1 regardless of readdir order.
fn list_batteries(root: &Path, reader: &mut AttrReader) -> Option<Vec<PathBuf>> {
    let entries = fs::read_dir(root).ok()?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    paths.sort();
    let mut batteries = Vec::new();
    for path in paths {
        if path.is_dir() {
            reader.enter(&path);
            if is_system_battery_in(reader, &path) {
                batteries.push(path);
            }
        }
    }
    Some(batteries)
}

/// Reads each cached battery directory into `batteries` (cleared first, so a reused vector does
/// not allocate in steady state) and aggregates them.
fn read_listed(
    reader: &mut AttrReader,
    dirs: &[PathBuf],
    batteries: &mut Vec<Battery>,
) -> PowerSnapshot {
    batteries.clear();
    for dir in dirs {
        if let Some(battery) = read_battery(reader, dir) {
            batteries.push(battery);
        }
    }
    aggregate(batteries.as_slice())
}

fn is_system_battery_in(reader: &mut AttrReader, dir: &Path) -> bool {
    if reader
        .text("scope")
        .is_some_and(|scope| scope.eq_ignore_ascii_case("Device"))
    {
        return false;
    }
    if let Some(kind) = reader.text("type") {
        kind.eq_ignore_ascii_case("Battery")
    } else {
        let name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        name.starts_with("bat") || name.starts_with("cmb") || name.contains("battery")
    }
}

/// Reads one battery directory. `present=0` means the slot is empty, so it yields `None`.
fn read_battery(reader: &mut AttrReader, dir: &Path) -> Option<Battery> {
    reader.enter(dir);
    if reader.u64("present") == Some(0) {
        return None;
    }
    let percent = percent_in(reader);
    let state = state_of(reader.text("status"));
    let power_uw = reader
        .u64("power_now")
        .or_else(|| power_from_current_voltage(reader))
        .filter(|value| *value > 0);
    Some(Battery {
        percent,
        state,
        power_uw,
    })
}

/// Microwatts from `current_now` (µA) × `voltage_now` (µV), for batteries that expose no `power_now`.
/// The product is in picowatts, so it is divided by 10^6. `u128` keeps the product from overflowing.
fn power_from_current_voltage(reader: &mut AttrReader) -> Option<u64> {
    let current = reader.u64("current_now")?;
    let voltage = reader.u64("voltage_now")?;
    let microwatts = u128::from(current) * u128::from(voltage) / 1_000_000;
    Some(u64::try_from(microwatts).unwrap_or(u64::MAX))
}

/// Percentage from the first readable field: `capacity`, energy, charge, then `capacity_level`.
#[must_use]
pub fn percent_of(dir: &Path) -> Option<u8> {
    let mut reader = AttrReader::new();
    reader.enter(dir);
    percent_in(&mut reader)
}

fn percent_in(reader: &mut AttrReader) -> Option<u8> {
    if let Some(capacity) = reader.u64("capacity") {
        return Some(clamp_percent(capacity));
    }
    if let Some(percent) = ratio_percent(reader, "energy_now", "energy_full") {
        return Some(percent);
    }
    if let Some(percent) = ratio_percent(reader, "charge_now", "charge_full") {
        return Some(percent);
    }
    level_percent(reader.text("capacity_level")?)
}

/// `now * 100 / full`, rounded, when `full` is a positive capacity.
fn ratio_percent(reader: &mut AttrReader, now: &str, full: &str) -> Option<u8> {
    let now = reader.u64(now)?;
    let full = reader.u64(full).filter(|value| *value > 0)?;
    let percent = now.saturating_mul(100).saturating_add(full / 2) / full;
    Some(clamp_percent(percent))
}

/// Coarse `capacity_level` words. These are approximations for firmware that reports no number.
#[must_use]
pub fn level_percent(level: &str) -> Option<u8> {
    match level.trim() {
        "Full" => Some(100),
        "High" => Some(75),
        "Normal" => Some(50),
        "Low" => Some(20),
        "Critical" => Some(5),
        _ => None,
    }
}

/// Maps the sysfs `status` word. Unrecognised or `Not charging` values are `Unknown`, which the
/// tray still shows unless the "only when relevant" option is on.
#[must_use]
pub fn state_of(status: Option<&str>) -> PowerState {
    match status.map(str::trim) {
        Some("Charging") => PowerState::Charging,
        Some("Discharging") => PowerState::Discharging,
        Some("Full") => PowerState::Full,
        Some("Empty") => PowerState::Empty,
        _ => PowerState::Unknown,
    }
}

/// Combines the system batteries into one indicator. Percent is the rounded mean of the readable
/// batteries; state prefers an active flow, then Full, then Unknown. When no battery reports a level
/// the result is "no battery" rather than 0%, so `merge_power` can use `UPower` and no false caution
/// glyph shows.
fn aggregate(batteries: &[Battery]) -> PowerSnapshot {
    if batteries.iter().all(|battery| battery.percent.is_none()) {
        return PowerSnapshot {
            available: ServiceAvailability::Available,
            ..PowerSnapshot::default()
        };
    }
    let (sum, count) = batteries
        .iter()
        .filter_map(|battery| battery.percent.map(u32::from))
        .fold((0u32, 0u32), |(sum, count), value| (sum + value, count + 1));
    // No battery reports a percent: say so as absent, not as a fabricated 0%, so merge_power can
    // fall back to UPower or hide the indicator.
    let Some(percent) = (sum + count / 2)
        .checked_div(count)
        .map(|value| u8::try_from(value).unwrap_or(100).min(100))
    else {
        return PowerSnapshot {
            available: ServiceAvailability::Available,
            ..PowerSnapshot::default()
        };
    };
    let state = if batteries
        .iter()
        .any(|battery| battery.state == PowerState::Discharging)
    {
        PowerState::Discharging
    } else if batteries
        .iter()
        .any(|battery| battery.state == PowerState::Charging)
    {
        PowerState::Charging
    } else if batteries
        .iter()
        .all(|battery| battery.state == PowerState::Full)
    {
        PowerState::Full
    } else if batteries
        .iter()
        .any(|battery| battery.state == PowerState::Empty)
    {
        PowerState::Empty
    } else {
        PowerState::Unknown
    };
    let power_rate = if matches!(state, PowerState::Charging | PowerState::Discharging) {
        // Saturating: a malformed `power_now` near u64::MAX must not overflow (panic in debug).
        let total: u64 = batteries
            .iter()
            .filter_map(|battery| battery.power_uw)
            .fold(0u64, u64::saturating_add);
        // Microwatts to watts; `power_rate_mw` keeps only a finite positive flow.
        power_rate_mw(state, total as f64 / 1_000_000.0)
    } else {
        None
    };
    PowerSnapshot {
        available: ServiceAvailability::Available,
        present: true,
        percent,
        state,
        cpu_percent: None,
        power_rate_mw: power_rate,
        time_to_empty_secs: None,
        time_to_full_secs: None,
    }
}

fn clamp_percent(value: u64) -> u8 {
    u8::try_from(value.min(100)).unwrap_or(100)
}

/// Reusable read state for one poll. `path` holds the current device directory and grows once;
/// each attribute read pushes its name, reads into `buf`, and pops the name again. Steady-state
/// polls therefore allocate nothing for paths or attribute contents.
#[derive(Debug, Clone)]
struct AttrReader {
    path: PathBuf,
    buf: Box<[u8; ATTR_BUF_LEN]>,
}

impl AttrReader {
    fn new() -> Self {
        Self {
            path: PathBuf::new(),
            buf: Box::new([0; ATTR_BUF_LEN]),
        }
    }

    /// Points the reader at one device directory, reusing the path buffer's capacity.
    fn enter(&mut self, dir: &Path) {
        self.path.clear();
        self.path.push(dir);
    }

    /// Trimmed text of one attribute, or `None` when it is missing, unreadable or not UTF-8.
    fn text(&mut self, name: &str) -> Option<&str> {
        self.path.push(name);
        let len = read_bounded(&self.path, &mut self.buf[..]);
        self.path.pop();
        let len = len?;
        std::str::from_utf8(&self.buf[..len]).ok().map(str::trim)
    }

    fn u64(&mut self, name: &str) -> Option<u64> {
        self.text(name)?.parse().ok()
    }
}

/// Reads `path` into `buf` until end of file or a full buffer. `None` when the file cannot be
/// opened or read, which are the same failure cases `read_to_string` reported.
fn read_bounded(path: &Path, buf: &mut [u8]) -> Option<usize> {
    let mut file = File::open(path).ok()?;
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(filled)
}

/// Stateful sysfs poller. Owns the last published snapshot and the next poll deadline; the
/// caller decides when to call [`SysfsPower::poll`], normally at [`SysfsPower::next_poll_in`].
#[derive(Debug, Clone)]
pub struct SysfsPower {
    root: PathBuf,
    snapshot: PowerSnapshot,
    absent_reads: u8,
    next_poll: Option<Instant>,
    /// A kernel `power_supply` uevent source is live, so the periodic fallback is disarmed.
    event_driven: bool,
    /// The last fallback tick could not use the event source, so its owner should retry it.
    resubscribe: bool,
    /// Reusable path and byte buffers for attribute reads.
    reader: AttrReader,
    /// Battery directories from the last listing of `root`.
    batteries: Vec<PathBuf>,
    /// When `batteries` was listed; `None` forces a re-list on the next poll.
    listed_at: Option<Instant>,
    /// Reused per-poll battery readings, so steady polls do not allocate.
    readings: Vec<Battery>,
    /// Bumped only when a poll changes `snapshot`. Read via [`Self::revision`].
    revision: u64,
}

/// One fallback tick's plan: keep the degraded timer and ask the owner to retry the kernel
/// event source, or stop polling because the event source is live again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FallbackPlan {
    next_poll: Option<Instant>,
    resubscribe: bool,
}

fn fallback_plan(event_driven: bool, now: Instant, interval: Duration) -> FallbackPlan {
    if event_driven {
        FallbackPlan {
            next_poll: None,
            resubscribe: false,
        }
    } else {
        FallbackPlan {
            next_poll: Some(now + interval),
            resubscribe: true,
        }
    }
}

impl SysfsPower {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            snapshot: PowerSnapshot::default(),
            absent_reads: 0,
            next_poll: None,
            event_driven: false,
            resubscribe: false,
            reader: AttrReader::new(),
            batteries: Vec::new(),
            listed_at: None,
            readings: Vec::new(),
            revision: 0,
        }
    }

    /// Counter of published-snapshot changes. Equal values mean `snapshot()` is unchanged.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Forces the next poll to re-list `root`. The owner calls this on a power-supply uevent, so a
    /// battery that was just added or removed is picked up without waiting for `LISTING_MAX_AGE`.
    pub fn invalidate_listing(&mut self) {
        self.listed_at = None;
    }

    /// Reads the battery attributes using the cached listing. The listing is rebuilt when it is
    /// missing or older than `LISTING_MAX_AGE`, when `root` is no longer a directory, or when a
    /// cached battery directory has vanished (so a removed battery never reads as present).
    fn read_now(&mut self, now: Instant) -> PowerSnapshot {
        let stale = match self.listed_at {
            None => true,
            Some(listed) => {
                now.saturating_duration_since(listed) >= LISTING_MAX_AGE
                    || !self.root.is_dir()
                    || self.batteries.iter().any(|dir| !dir.is_dir())
            }
        };
        if stale {
            if let Some(dirs) = list_batteries(&self.root, &mut self.reader) {
                self.batteries = dirs;
                self.listed_at = Some(now);
            } else {
                self.batteries.clear();
                self.listed_at = None;
                return unavailable();
            }
        }
        read_listed(&mut self.reader, &self.batteries, &mut self.readings)
    }

    /// Disarms the periodic fallback while a kernel uevent source delivers battery
    /// changes, and re-arms it when that source goes away. Clearing the deadline is
    /// what keeps an idle reactor from waking every [`POLL_INTERVAL`].
    pub fn set_event_driven(&mut self, event_driven: bool) {
        self.event_driven = event_driven;
        self.resubscribe = !event_driven;
        if event_driven {
            self.next_poll = None;
        }
    }

    /// Retries the kernel event source when the last fallback tick asked for it. The owner
    /// passes a `retry` that re-opens and registers the uevent source; when it reports success
    /// the fallback timer is disarmed, so polling stops until the source goes away again.
    /// Returns whether the event source is now live.
    pub fn retry_event_source(&mut self, retry: impl FnOnce() -> bool) -> bool {
        if !self.resubscribe {
            return false;
        }
        self.resubscribe = false;
        if retry() {
            self.set_event_driven(true);
            true
        } else {
            false
        }
    }

    /// Reads the root now and schedules the next fallback poll: `POLL_INTERVAL` later, or
    /// `POLL_INTERVAL_AC_FULL` while the battery is full on AC. Returns whether the published
    /// snapshot changed.
    pub fn poll(&mut self, now: Instant) -> bool {
        let fresh = self.read_now(now);
        let next = if fresh.present {
            self.absent_reads = 0;
            fresh
        } else if !self.event_driven
            && self.snapshot.present
            && fresh.available == ServiceAvailability::Available
            && self.absent_reads + 1 < ABSENT_READS_TO_HIDE
        {
            // Only hold an absence if another timed read will confirm it.
            self.absent_reads += 1;
            self.snapshot
        } else {
            self.absent_reads = ABSENT_READS_TO_HIDE;
            fresh
        };
        let interval = if next.present && next.state == PowerState::Full {
            POLL_INTERVAL_AC_FULL
        } else {
            POLL_INTERVAL
        };
        let plan = fallback_plan(self.event_driven, now, interval);
        self.next_poll = plan.next_poll;
        self.resubscribe |= plan.resubscribe;
        let changed = next != self.snapshot;
        if changed {
            self.snapshot = next;
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    #[must_use]
    pub fn snapshot(&self) -> PowerSnapshot {
        self.snapshot
    }

    /// Time until the next poll is due; `None` before the first poll.
    #[must_use]
    pub fn next_poll_in(&self, now: Instant) -> Option<Duration> {
        self.next_poll.map(|due| due.saturating_duration_since(now))
    }

    /// True when a poll is due (never polled, or the deadline has passed). While
    /// event-driven there is no deadline, so only an explicit uevent read polls.
    #[must_use]
    pub fn is_due(&self, now: Instant) -> bool {
        match self.next_poll {
            Some(due) => now >= due,
            None => !self.event_driven,
        }
    }
}

/// Picks the battery source for the indicator. A system battery found in sysfs wins; otherwise a
/// present `UPower` display device; otherwise sysfs (available, no battery) or `UPower` as-is.
/// The `UPower` battery menu CPU sample is carried over whichever source wins. The sysfs reader has
/// no time-remaining estimate and may have no rate, so `UPower`'s rate and estimates fill those gaps
/// when it reports the same battery state. A sysfs value, when present, always wins.
#[must_use]
pub fn merge_power(sysfs: PowerSnapshot, upower: PowerSnapshot) -> PowerSnapshot {
    let chosen = if sysfs.present {
        sysfs
    } else if upower.present {
        upower
    } else if sysfs.available == ServiceAvailability::Available {
        sysfs
    } else {
        upower
    };
    let mut merged = PowerSnapshot {
        cpu_percent: upower.cpu_percent,
        ..chosen
    };
    if upower.present && upower.state == merged.state {
        merged.power_rate_mw = merged.power_rate_mw.or(upower.power_rate_mw);
        merged.time_to_empty_secs = merged.time_to_empty_secs.or(upower.time_to_empty_secs);
        merged.time_to_full_secs = merged.time_to_full_secs.or(upower.time_to_full_secs);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Fake `/sys/class/power_supply` in a unique temp directory, removed on drop.
    struct FakeSysfs {
        root: PathBuf,
    }

    impl FakeSysfs {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let root = std::env::temp_dir().join(format!(
                "flamewm-power-{label}-{}-{nanos}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&root).expect("fake sysfs root");
            Self { root }
        }

        fn device(&self, name: &str, attrs: &[(&str, &str)]) {
            let dir = self.root.join(name);
            fs::create_dir_all(&dir).expect("device dir");
            for (file, value) in attrs {
                fs::write(dir.join(file), format!("{value}\n")).expect("attr");
            }
        }

        fn remove(&self, name: &str) {
            fs::remove_dir_all(self.root.join(name)).expect("remove device");
        }
    }

    impl Drop for FakeSysfs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn huge_power_now_values_saturate_instead_of_overflowing() {
        let sysfs = FakeSysfs::new("huge-power");
        for name in ["BAT0", "BAT1"] {
            sysfs.device(
                name,
                &[
                    ("type", "Battery"),
                    ("capacity", "50"),
                    ("status", "Discharging"),
                    ("power_now", "18446744073709551615"),
                ],
            );
        }
        let snapshot = read_power_supply(&sysfs.root);
        assert!(snapshot.present);
        assert_eq!(snapshot.percent, 50);
    }

    #[test]
    fn bat0_energy_based_reports_percent_state_and_rate() {
        let sysfs = FakeSysfs::new("energy");
        sysfs.device(
            "BAT0",
            &[
                ("type", "Battery"),
                ("present", "1"),
                ("status", "Discharging"),
                ("energy_now", "30000000"),
                ("energy_full", "40000000"),
                ("power_now", "8000000"),
            ],
        );
        let snapshot = read_power_supply(&sysfs.root);
        assert_eq!(snapshot.available, ServiceAvailability::Available);
        assert!(snapshot.present);
        assert_eq!(snapshot.percent, 75);
        assert_eq!(snapshot.state, PowerState::Discharging);
        assert_eq!(snapshot.power_rate_mw, Some(8000));
    }

    #[test]
    fn current_and_voltage_give_the_rate_when_power_now_is_missing() {
        let sysfs = FakeSysfs::new("current-voltage");
        sysfs.device(
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "60"),
                ("status", "Discharging"),
                ("current_now", "2000000"),
                ("voltage_now", "12000000"),
            ],
        );
        let snapshot = read_power_supply(&sysfs.root);
        // 2 A × 12 V = 24 W.
        assert_eq!(snapshot.power_rate_mw, Some(24_000));
    }

    #[test]
    fn battery_without_any_percent_field_is_absent_so_upower_level_wins() {
        let sysfs = FakeSysfs::new("no-percent");
        sysfs.device(
            "BAT0",
            &[
                ("type", "Battery"),
                ("present", "1"),
                ("status", "Discharging"),
                ("power_now", "8000000"),
            ],
        );
        let sysfs_snapshot = read_power_supply(&sysfs.root);
        assert!(
            !sysfs_snapshot.present,
            "a battery with no percent is not shown as 0%"
        );
        let upower = PowerSnapshot {
            available: ServiceAvailability::Available,
            present: true,
            percent: 73,
            state: PowerState::Discharging,
            ..PowerSnapshot::default()
        };
        let merged = merge_power(sysfs_snapshot, upower);
        assert!(merged.present);
        assert_eq!(merged.percent, 73);
    }

    #[test]
    fn percentless_battery_without_upower_hides_the_indicator() {
        let sysfs = FakeSysfs::new("no-percent-hidden");
        sysfs.device("BAT0", &[("type", "Battery"), ("status", "Discharging")]);
        let merged = merge_power(
            read_power_supply(&sysfs.root),
            PowerSnapshot {
                available: ServiceAvailability::Unavailable,
                ..PowerSnapshot::default()
            },
        );
        assert!(
            !merged.present,
            "no percent and no UPower level must hide, not show 0%"
        );
    }

    #[test]
    fn bat1_charge_based_without_energy_or_capacity_files() {
        // Bay Trail ACPI batteries often expose only uAh charge counters and no `capacity`.
        let sysfs = FakeSysfs::new("charge");
        sysfs.device(
            "BAT1",
            &[
                ("type", "Battery"),
                ("status", "Charging"),
                ("charge_now", "2000000"),
                ("charge_full", "4000000"),
            ],
        );
        let snapshot = read_power_supply(&sysfs.root);
        assert!(snapshot.present);
        assert_eq!(snapshot.percent, 50);
        assert_eq!(snapshot.state, PowerState::Charging);
        assert_eq!(snapshot.power_rate_mw, None);
    }

    #[test]
    fn capacity_level_only_battery_falls_back_to_level_word() {
        let sysfs = FakeSysfs::new("level");
        sysfs.device(
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("capacity_level", "Normal"),
            ],
        );
        let snapshot = read_power_supply(&sysfs.root);
        assert!(snapshot.present);
        assert_eq!(snapshot.percent, 50);
        assert_eq!(snapshot.state, PowerState::Discharging);
    }

    #[test]
    fn unknown_level_word_gives_no_fabricated_percent() {
        assert_eq!(level_percent("Unknown"), None);
        assert_eq!(level_percent("High"), Some(75));
    }

    #[test]
    fn not_charging_status_is_present_and_unknown_state() {
        let sysfs = FakeSysfs::new("notcharging");
        sysfs.device(
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Not charging"),
                ("capacity", "100"),
            ],
        );
        let snapshot = read_power_supply(&sysfs.root);
        assert!(snapshot.present);
        assert_eq!(snapshot.percent, 100);
        assert_eq!(snapshot.state, PowerState::Unknown);
    }

    #[test]
    fn battery_without_any_level_yields_to_upower_instead_of_zero_percent() {
        let sysfs = FakeSysfs::new("nolevel");
        sysfs.device("BAT0", &[("type", "Battery"), ("status", "Discharging")]);
        let from_sysfs = read_power_supply(&sysfs.root);
        assert!(!from_sysfs.present);
        let upower = PowerSnapshot {
            available: ServiceAvailability::Available,
            present: true,
            percent: 80,
            state: PowerState::Discharging,
            cpu_percent: None,
            power_rate_mw: None,
            time_to_empty_secs: None,
            time_to_full_secs: None,
        };
        let merged = merge_power(from_sysfs, upower);
        assert!(merged.present);
        assert_eq!(merged.percent, 80);
    }

    #[test]
    fn capacity_file_wins_over_energy_and_charge() {
        let sysfs = FakeSysfs::new("capacity");
        sysfs.device(
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Full"),
                ("capacity", "97"),
                ("energy_now", "1"),
                ("energy_full", "100"),
            ],
        );
        let snapshot = read_power_supply(&sysfs.root);
        assert_eq!(snapshot.percent, 97);
        assert_eq!(snapshot.state, PowerState::Full);
    }

    #[test]
    fn ac_only_desktop_has_no_battery_and_stays_hidden() {
        let sysfs = FakeSysfs::new("ac");
        sysfs.device("AC", &[("type", "Mains"), ("online", "1")]);
        let snapshot = read_power_supply(&sysfs.root);
        assert_eq!(snapshot.available, ServiceAvailability::Available);
        assert!(!snapshot.present);
    }

    #[test]
    fn missing_root_is_unavailable_not_absent() {
        let snapshot = read_power_supply(Path::new("/nonexistent/flamewm-power-root"));
        assert_eq!(snapshot.available, ServiceAvailability::Unavailable);
        assert!(!snapshot.present);
    }

    #[test]
    fn scope_device_peripheral_battery_is_ignored() {
        let sysfs = FakeSysfs::new("peripheral");
        sysfs.device(
            "hidpp_battery_0",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("status", "Discharging"),
                ("capacity", "20"),
            ],
        );
        let alone = read_power_supply(&sysfs.root);
        assert!(
            !alone.present,
            "a mouse battery must not show as the system battery"
        );

        sysfs.device(
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Charging"),
                ("capacity", "64"),
            ],
        );
        let with_system = read_power_supply(&sysfs.root);
        assert!(with_system.present);
        assert_eq!(with_system.percent, 64, "only the system battery counts");
    }

    #[test]
    fn bat0_and_cmb0_by_name_are_averaged() {
        let sysfs = FakeSysfs::new("two");
        sysfs.device("BAT0", &[("type", "Battery"), ("capacity", "40")]);
        sysfs.device("CMB0", &[("capacity", "60")]);
        let snapshot = read_power_supply(&sysfs.root);
        assert!(snapshot.present);
        assert_eq!(snapshot.percent, 50);
    }

    #[test]
    fn present_zero_slot_is_not_a_battery() {
        let sysfs = FakeSysfs::new("slot");
        sysfs.device(
            "BAT0",
            &[("type", "Battery"), ("present", "0"), ("capacity", "10")],
        );
        assert!(!read_power_supply(&sysfs.root).present);
    }

    #[test]
    fn transient_absence_holds_then_hides() {
        let sysfs = FakeSysfs::new("transient");
        sysfs.device("BAT0", &[("type", "Battery"), ("capacity", "80")]);
        let mut poller = SysfsPower::new(sysfs.root.clone());
        let t0 = Instant::now();
        assert!(poller.is_due(t0));
        assert!(poller.poll(t0));
        assert!(poller.snapshot().present);
        assert_eq!(poller.next_poll_in(t0), Some(POLL_INTERVAL));

        // The battery vanishes for one read: still shown.
        sysfs.remove("BAT0");
        let t1 = t0 + POLL_INTERVAL;
        poller.poll(t1);
        assert!(poller.snapshot().present, "one absent read is held");

        // Second consecutive absent read: hidden.
        let t2 = t1 + POLL_INTERVAL;
        assert!(poller.poll(t2));
        assert!(!poller.snapshot().present);
        assert_eq!(poller.snapshot().available, ServiceAvailability::Available);
    }

    #[test]
    fn event_driven_removal_updates_cache_without_another_wakeup() {
        let sysfs = FakeSysfs::new("event-removal");
        sysfs.device("BAT0", &[("type", "Battery"), ("capacity", "80")]);
        let mut power = SysfsPower::new(sysfs.root.clone());
        let now = Instant::now();
        assert!(power.poll(now));

        power.set_event_driven(true);
        sysfs.remove("BAT0");
        assert!(power.poll(now));
        assert!(!power.snapshot().present);
        assert_eq!(power.next_poll_in(now), None);
        assert!(!power.is_due(now + POLL_INTERVAL));
    }

    #[test]
    fn fallback_plan_disarms_only_for_a_live_event_source() {
        let now = Instant::now();
        let degraded = fallback_plan(false, now, POLL_INTERVAL);
        assert_eq!(degraded.next_poll, Some(now + POLL_INTERVAL));
        assert!(degraded.resubscribe);
        let live = fallback_plan(true, now, POLL_INTERVAL);
        assert_eq!(live.next_poll, None);
        assert!(!live.resubscribe);
    }

    #[test]
    fn fallback_tick_retries_the_event_source_then_stops_polling() {
        let sysfs = FakeSysfs::new("fallback-retry");
        sysfs.device("BAT0", &[("type", "Battery"), ("capacity", "80")]);
        let mut power = SysfsPower::new(sysfs.root.clone());
        let t0 = Instant::now();
        power.poll(t0);
        assert_eq!(power.next_poll_in(t0), Some(POLL_INTERVAL));

        let mut attempts = 0;
        assert!(!power.retry_event_source(|| {
            attempts += 1;
            false
        }));
        assert_eq!(attempts, 1);
        assert_eq!(
            power.next_poll_in(t0),
            Some(POLL_INTERVAL),
            "a failed retry keeps the degraded timer"
        );

        // The next fallback tick asks again, and success stops the timer.
        power.poll(t0 + POLL_INTERVAL);
        assert!(power.retry_event_source(|| true));
        assert_eq!(power.next_poll_in(t0 + POLL_INTERVAL), None);
        assert!(!power.is_due(t0 + 2 * POLL_INTERVAL));
        assert!(
            !power.retry_event_source(|| {
                attempts += 1;
                true
            }),
            "nothing is retried once the source is live"
        );
        assert_eq!(attempts, 1);
    }

    #[test]
    fn losing_the_event_source_rearms_the_retry() {
        let sysfs = FakeSysfs::new("recovered");
        sysfs.device("BAT0", &[("type", "Battery"), ("capacity", "80")]);
        let mut power = SysfsPower::new(sysfs.root.clone());
        let t0 = Instant::now();
        power.poll(t0);
        power.set_event_driven(true);
        assert_eq!(power.next_poll_in(t0), None);
        assert!(!power.retry_event_source(|| true));

        power.set_event_driven(false);
        assert!(power.is_due(t0 + POLL_INTERVAL));
        assert!(power.retry_event_source(|| true));
        assert_eq!(power.next_poll_in(t0 + POLL_INTERVAL), None);
    }

    /// Idle wakeup budget: the battery poll is the only periodic source of an otherwise idle
    /// compositor, so its cadence is pinned to the minute band (never under 30 s).
    #[test]
    fn battery_poll_is_minute_scale() {
        assert!(
            POLL_INTERVAL >= Duration::from_secs(30),
            "{POLL_INTERVAL:?}"
        );
        assert!(
            POLL_INTERVAL <= Duration::from_secs(120),
            "{POLL_INTERVAL:?}"
        );
    }

    #[test]
    fn merge_carries_upower_rate_and_estimates_into_a_sysfs_battery() {
        let sysfs_battery = PowerSnapshot {
            available: ServiceAvailability::Available,
            present: true,
            percent: 40,
            state: PowerState::Discharging,
            cpu_percent: None,
            power_rate_mw: None,
            time_to_empty_secs: None,
            time_to_full_secs: None,
        };
        let upower_battery = PowerSnapshot {
            cpu_percent: Some(3),
            power_rate_mw: Some(9_500),
            time_to_empty_secs: Some(7_200),
            time_to_full_secs: None,
            ..sysfs_battery
        };
        let merged = merge_power(sysfs_battery, upower_battery);
        assert_eq!(merged.power_rate_mw, Some(9_500));
        assert_eq!(merged.time_to_empty_secs, Some(7_200));
        assert_eq!(merged.time_to_full_secs, None);
        assert_eq!(merged.cpu_percent, Some(3));

        // A sysfs rate is authoritative when present.
        let sysfs_with_rate = PowerSnapshot {
            power_rate_mw: Some(8_000),
            ..sysfs_battery
        };
        assert_eq!(
            merge_power(sysfs_with_rate, upower_battery).power_rate_mw,
            Some(8_000)
        );

        // UPower estimates for another battery state describe a different flow: not carried.
        let charging_upower = PowerSnapshot {
            state: PowerState::Charging,
            ..upower_battery
        };
        assert_eq!(
            merge_power(sysfs_battery, charging_upower).time_to_empty_secs,
            None
        );
    }

    #[test]
    fn merge_prefers_sysfs_battery_then_upower_then_sysfs_absent() {
        let sysfs_battery = PowerSnapshot {
            available: ServiceAvailability::Available,
            present: true,
            percent: 40,
            state: PowerState::Charging,
            cpu_percent: None,
            power_rate_mw: None,
            time_to_empty_secs: None,
            time_to_full_secs: None,
        };
        let upower_battery = PowerSnapshot {
            percent: 41,
            cpu_percent: Some(12),
            ..sysfs_battery
        };
        let merged = merge_power(sysfs_battery, upower_battery);
        assert_eq!(merged.percent, 40);
        assert_eq!(merged.cpu_percent, Some(12));

        let no_sysfs_battery = PowerSnapshot {
            present: false,
            ..sysfs_battery
        };
        assert_eq!(merge_power(no_sysfs_battery, upower_battery).percent, 41);

        let none = PowerSnapshot {
            available: ServiceAvailability::Available,
            ..PowerSnapshot::default()
        };
        let upower_absent = PowerSnapshot {
            available: ServiceAvailability::Unavailable,
            ..PowerSnapshot::default()
        };
        assert_eq!(
            merge_power(none, upower_absent).available,
            ServiceAvailability::Available
        );
    }
}
