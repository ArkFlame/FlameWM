//! Linux procfs sampler. All filesystem reads run off the X11/UI thread.
//! PID plus process start-time is the authority for selecting a live process.
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process, pidfd_open, pidfd_send_signal};

#[derive(Clone, Debug, Default)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    /// Number of ancestors that are also in the snapshot; 0 for roots. Drives tree indentation.
    pub depth: u32,
    pub start: u64,
    /// `name`, `user` and `command` are shared: the cache and the snapshot clone a `Process` per
    /// rotating read, and an `Arc<str>` clone is a refcount bump instead of a heap copy.
    pub name: Arc<str>,
    pub user: Arc<str>,
    pub state: char,
    pub nice: i32,
    pub priority: i64,
    pub threads: u32,
    pub rss_kib: u64,
    pub virt_kib: u64,
    pub cpu: f64,
    pub command: Arc<str>,
    ticks: u64,
}

#[derive(Debug, Default)]
pub struct Snapshot {
    pub processes: Vec<Process>,
    pub cores: Vec<f64>,
    pub cpu_total: f64,
    pub mem_total: u64,
    pub mem_used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub load: String,
    pub uptime: String,
    pub tasks: usize,
    pub threads: u64,
    pub running: usize,
    pub net_rx: f64,
    pub net_tx: f64,
}

#[derive(Default)]
pub struct Sampler {
    prev_global: Option<Cpu>,
    prev_cores: Vec<Cpu>,
    /// Per-PID state kept between samples; entries not seen in the last sample are dropped.
    tasks: HashMap<u32, Cached>,
    /// Reused read buffer for every procfs file of a sample.
    scratch: Vec<u8>,
    /// Reused `/proc/<pid>/<file>` path, so no `format!` allocation per task read.
    path: String,
    /// Reused text buffer for the whole-file procfs reads of a sample.
    text: String,
    /// Reused sanitized `cmdline` buffer, so a static-field refresh allocates only the `Arc<str>`.
    command_text: String,
    /// Pids of the current `/proc` listing, ascending and unique. Each sample re-lists `/proc` into
    /// `listing` and swaps it in, so an exited pid is never walked again.
    pids: Vec<u32>,
    /// Reused buffer for the next `/proc` listing, swapped into `pids` once it is complete.
    listing: Vec<u32>,
    /// Reused per-core counters for `/proc/stat`; swapped with `prev_cores` each sample.
    cores: Vec<Cpu>,
    /// Reused CPU ranking behind the hot set; cleared each sample, capacity kept.
    ranked: Vec<(f64, u32)>,
    tick: u64,
    page_bytes: u64,
    user_cache: Option<HashMap<u32, Arc<str>>>,
    /// When `user_cache` was last read; the miss-driven refresh waits `USER_REFRESH` after it.
    user_read_at: Option<Instant>,
    /// Set when a sampled pid's uid is missing from `user_cache`; cleared by the next re-read.
    user_miss: bool,
    /// Physical-interface totals of the last good sample and when they were read.
    prev_net: Option<(NetTotals, Instant)>,
    /// Highest-CPU processes of the last sample, ascending. Read `/proc/<pid>/stat` every tick.
    /// A sorted `Vec` is probed by the pid walk with one forward index and no hashing.
    hot: Vec<u32>,
}

/// Processes re-read every tick because they carry the most CPU. Others are re-read on a rotating
/// schedule of one tick in `SLOW_TICKS`, and keep their last sample in between.
pub const HOT_COUNT: usize = 64;
pub const SLOW_TICKS: u64 = 4;
/// Minimum gap between `/etc/passwd` re-reads triggered by a uid miss.
const USER_REFRESH: Duration = Duration::from_secs(30);

/// Whether a non-hot pid is due for its rotating `stat` read on this tick.
pub fn slow_due(pid: u32, tick: u64) -> bool {
    tick % SLOW_TICKS == u64::from(pid) % SLOW_TICKS
}

/// Whether a pid's `status` (uid) and `cmdline` are read on this sample. The `stat` read that
/// feeds CPU and RSS is unaffected. A new pid (or a recycled one) always reads its detail. A
/// known pid reads it only while it is in the hot (top-CPU) set and its cached detail is stale.
/// A cold known pid keeps its last detail, and a stale one refreshes once it climbs into the set.
pub fn detail_due(known: bool, hot: bool, stale: bool) -> bool {
    !known || (hot && stale)
}

/// Cadence multiplier while memory is nearly exhausted. A machine that is swapping pays for every
/// `/proc` walk and every fresh snapshot, so the sampler backs off instead of competing for CPU.
pub const PRESSURE_STRETCH: u32 = 3;

/// Whether less than 5% of RAM is available, judged from one sample's own totals. A zero total
/// (no reading yet) never counts as pressure.
pub fn under_memory_pressure(mem_total: u64, mem_used: u64) -> bool {
    mem_total != 0 && mem_used.saturating_mul(100) >= mem_total.saturating_mul(95)
}

/// The sample interval for this tick: `base` as given, stretched by `PRESSURE_STRETCH` under
/// pressure. Saturates rather than overflowing for a huge `base`.
pub fn stretched_interval(base: Duration, pressured: bool) -> Duration {
    if pressured {
        base.saturating_mul(PRESSURE_STRETCH)
    } else {
        base
    }
}

/// CPU percent of one process over the span of global CPU ticks since its last `stat` read.
/// A zero span (no time passed) reports 0 rather than dividing by zero.
pub fn cpu_percent(process_ticks: u64, span_ticks: u64, cpu_count: f64) -> f64 {
    if span_ticks == 0 {
        return 0.0;
    }
    100.0 * cpu_count * process_ticks as f64 / span_ticks as f64
}

/// Rebuilds `hot` with the `HOT_COUNT` highest-CPU pids of `processes`, ascending, reusing `hot`
/// and `ranked` so the per-sample hot-set update allocates nothing after the first sample.
pub fn hot_pids_into(hot: &mut Vec<u32>, ranked: &mut Vec<(f64, u32)>, processes: &[Process]) {
    ranked.clear();
    ranked.extend(processes.iter().map(|p| (p.cpu, p.pid)));
    if ranked.len() > HOT_COUNT {
        ranked.select_nth_unstable_by(HOT_COUNT, |a, b| b.0.total_cmp(&a.0));
        ranked.truncate(HOT_COUNT);
    }
    hot.clear();
    hot.extend(ranked.iter().map(|&(_, pid)| pid));
    // Ascending, so the pid walk can test membership with one forward index instead of hashing.
    // A snapshot hands us processes in pid order; when they all fit in `hot` the extension is
    // already ascending, so sorting again is pure work with no effect on the membership set.
    if !hot.windows(2).all(|pair| pair[0] < pair[1]) {
        hot.sort_unstable();
    }
}

/// Static-per-process fields are re-read on first sight, on a rename (comm changed), on PID
/// reuse, and at most every `STATIC_REFRESH_TICKS * 4` samples, which bounds stale setuid and
/// same-name exec without paying for an identity probe on every tick.
const STATIC_REFRESH_TICKS: u64 = 5;
/// Permission-denied entries back off from one sample up to 32 samples at the normal cadence.
const MAX_PERMISSION_BACKOFF_TICKS: u64 = 32;

fn permission_backoff_ticks(failures: u8) -> u64 {
    1_u64 << u32::from(failures.saturating_sub(1).min(5))
}

/// Pid named by one `/proc` entry: digits only, so `.`, `..`, `self`, `thread-self` and `sys` are not.
fn parse_pid_entry(name: &[u8]) -> Option<u32> {
    parse_uint(name).and_then(|value| u32::try_from(value).ok())
}

#[derive(Default)]
struct Cached {
    start: u64,
    ticks: u64,
    seen: u64,
    refreshed: u64,
    name: Arc<str>,
    user: Arc<str>,
    command: Arc<str>,
    /// Last full `stat` sample, reused between rotating reads.
    last: Option<Process>,
    /// Global CPU total ticks at this process's last `stat` read.
    read_total: u64,
    /// Retry deadline for a procfs `stat` denied by permissions; zero means not backed off.
    retry_at: u64,
    /// Consecutive `stat` permission failures, capped by the bounded retry schedule.
    permission_failures: u8,
    /// A detail read that was due was deferred because the row was off-screen; the next sample
    /// that needs the row performs it instead of waiting for the hot set or the hard deadline.
    detail_pending: bool,
    /// mtime of `/proc/<pid>/stat` at the last static refresh. Procfs stamps the inode when the
    /// task is created, so this and `start` identify a pid without a second content read.
    stat_mtime: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Default)]
struct Cpu {
    total: u64,
    busy: u64,
}
fn cpu_ticks(line: &str) -> Option<Cpu> {
    let mut fields = line.split_whitespace();
    let _name = fields.next()?;
    // The first eight counters are user..steal; idle plus iowait is the idle share.
    let mut values = [0_u64; 8];
    let mut count = 0;
    for field in fields.take(8) {
        values[count] = field.parse().ok()?;
        count += 1;
    }
    if count < 4 {
        return None;
    }
    let total = values[..count]
        .iter()
        .try_fold(0_u64, |sum, value| sum.checked_add(*value))?;
    let idle = values[3].checked_add(values.get(4).copied().unwrap_or(0))?;
    Some(Cpu {
        total,
        busy: total.checked_sub(idle)?,
    })
}
/// Whole-file procfs read into the sampler's reused text buffer: `/proc/stat`, `meminfo` and
/// `net/dev` are a few kilobytes per sample, so their capacity is kept instead of allocating a
/// fresh `String` on every tick. A failed or partial read yields the empty string.
fn read_text<'a>(buf: &'a mut String, path: &str) -> &'a str {
    buf.clear();
    match fs::File::open(path) {
        Ok(mut file) => {
            if file.read_to_string(buf).is_err() {
                buf.clear();
            }
            buf.as_str()
        }
        Err(_) => "",
    }
}
/// Fills the reused `cores` buffer with the per-core counters and returns the aggregate line.
/// The sampler swaps this buffer with `prev_cores` each sample, so the per-second `/proc/stat`
/// refresh allocates no `Vec` after the first sample.
fn load_cpu_into(text: &str, cores: &mut Vec<Cpu>) -> Cpu {
    cores.clear();
    let mut lines = text.lines().take_while(|line| line.starts_with("cpu"));
    let total = lines.next().and_then(cpu_ticks).unwrap_or_default();
    cores.extend(lines.filter_map(cpu_ticks));
    total
}
fn percent(now: Cpu, old: Cpu) -> f64 {
    let total = now.total.saturating_sub(old.total);
    if total == 0 {
        0.0
    } else {
        100.0 * now.busy.saturating_sub(old.busy) as f64 / total as f64
    }
}

/// Parses one whitespace-delimited ASCII number. `None` for an empty or non-numeric field.
fn parse_uint(field: &[u8]) -> Option<u64> {
    if field.is_empty() {
        return None;
    }
    let mut value = 0_u64;
    for &byte in field {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
    }
    Some(value)
}

/// Same, accepting a leading `-` for the signed `priority` and `nice` fields.
fn parse_int(field: &[u8]) -> Option<i64> {
    if field.first() == Some(&b'-') {
        return i64::try_from(parse_uint(field.get(1..)?)?)
            .ok()
            .map(|value| -value);
    }
    i64::try_from(parse_uint(field)?).ok()
}

/// `/proc/[pid]/stat`: the comm field may contain spaces and closing parentheses.
/// Only the final closing parenthesis can delimit it. Parsing the raw bytes skips the UTF-8
/// validation of the whole line, the `char` decoding of whitespace splitting and the `parse::<>`
/// machinery, and keeps a process whose `comm` is not valid UTF-8 instead of dropping it.
/// The sampler reads bytes directly; this `&str` entry point backs the parser tests.
#[cfg(test)]
pub fn parse_stat(pid: u32, text: &str, page_bytes: u64) -> Option<Process> {
    parse_stat_bytes(pid, text.as_bytes(), page_bytes, None)
}

/// Same as `parse_stat`, but reuses `cached_name` when the unchanged `comm` bytes still match.
/// A process keeps its name for its whole life, so the rotating `stat` read then bumps a refcount
/// instead of building two fresh heap strings on every tick.
fn parse_stat_with_name(
    pid: u32,
    text: &[u8],
    page_bytes: u64,
    cached_name: Option<&Arc<str>>,
) -> Option<Process> {
    parse_stat_bytes(pid, text, page_bytes, cached_name)
}

fn parse_stat_bytes(
    pid: u32,
    text: &[u8],
    page_bytes: u64,
    cached_name: Option<&Arc<str>>,
) -> Option<Process> {
    let first = text.iter().position(|&byte| byte == b'(')?;
    let last = text.iter().rposition(|&byte| byte == b')')?;
    if first >= last {
        return None;
    }
    if parse_uint(text.get(..first)?.trim_ascii())? != u64::from(pid) {
        return None;
    }
    // One byte pass over the fields: the sampler parses a `stat` per due task per tick, so
    // collecting a `Vec<&str>` of all fifty-odd fields would allocate for every read.
    let rest = text.get(last + 1..)?;
    let mut state: Option<char> = None;
    let mut ppid: Option<u32> = None;
    let mut utime: Option<u64> = None;
    let mut stime: Option<u64> = None;
    let mut priority: Option<i64> = None;
    let mut nice: Option<i32> = None;
    let mut threads: Option<u32> = None;
    let mut start: Option<u64> = None;
    let mut vsize: Option<u64> = None;
    let mut pages: Option<u64> = None;
    let mut count = 0_usize;
    let mut index = 0_usize;
    while index < rest.len() {
        while index < rest.len() && rest[index].is_ascii_whitespace() {
            index += 1;
        }
        let begin = index;
        while index < rest.len() && !rest[index].is_ascii_whitespace() {
            index += 1;
        }
        if begin == index {
            break;
        }
        let field = &rest[begin..index];
        match count {
            // The state is a single ASCII letter; a non-ASCII byte still yields a usable char.
            0 => state = field.first().map(|&byte| char::from(byte)),
            1 => ppid = parse_uint(field).and_then(|value| u32::try_from(value).ok()),
            11 => utime = parse_uint(field),
            12 => stime = parse_uint(field),
            15 => priority = parse_int(field),
            16 => nice = parse_int(field).and_then(|value| i32::try_from(value).ok()),
            17 => threads = parse_uint(field).and_then(|value| u32::try_from(value).ok()),
            19 => start = parse_uint(field),
            20 => vsize = parse_uint(field),
            21 => pages = parse_uint(field),
            _ => {}
        }
        count += 1;
    }
    if count < 22 {
        return None;
    }
    // Field 24 (rss) is in pages: it replaces /proc/<pid>/status VmRSS, one read fewer per task.
    let comm = text.get(first + 1..last)?;
    // Sanitizing maps control bytes to spaces, so the raw comm is compared to the cached name
    // byte for byte; a rename (or the rare non-UTF-8 comm) rebuilds it through the lossy path.
    let name = match cached_name {
        Some(existing) if existing.as_bytes() == comm => Arc::clone(existing),
        _ => Arc::from(sanitize(&String::from_utf8_lossy(comm), 64)),
    };
    Some(Process {
        pid,
        ppid: ppid?,
        name,
        state: state?,
        priority: priority?,
        nice: nice?,
        threads: threads?,
        start: start?,
        virt_kib: vsize? / 1024,
        rss_kib: pages?.saturating_mul(page_bytes) / 1024,
        ticks: utime?.saturating_add(stime?),
        ..Process::default()
    })
}
/// Page size from the auxiliary vector (`AT_PAGESZ`): no libc call and no extra crate.
fn page_size_bytes() -> u64 {
    const AT_PAGESZ: u64 = 6;
    let Ok(auxv) = fs::read("/proc/self/auxv") else {
        return 4096;
    };
    auxv.as_chunks::<16>()
        .0
        .iter()
        .find_map(|pair| {
            let key = u64::from_ne_bytes(pair[..8].try_into().ok()?);
            let value = u64::from_ne_bytes(pair[8..].try_into().ok()?);
            (key == AT_PAGESZ && value != 0).then_some(value)
        })
        .unwrap_or(4096)
}
/// `/proc/<pid>/status` carries the real UID within its first lines; the bounded read lets the
/// kernel skip generating the VM, signal and cgroup counters the sampler never looks at.
const STATUS_PREFIX: usize = 2048;
/// Reads one procfs file into the reused buffer, optionally bounded by a byte limit.
/// Reads at most `limit` bytes into the reused buffer. `read_to_end` appends straight into its
/// spare capacity, so no zeroed stack chunk is copied per read; it also retries interrupted reads.
fn read_proc<'a>(buf: &'a mut Vec<u8>, file: &mut fs::File, limit: usize) -> Option<&'a [u8]> {
    buf.clear();
    Read::take(&mut *file, limit as u64).read_to_end(buf).ok()?;
    Some(buf.as_slice())
}

fn read_proc_prefix<'a>(buf: &'a mut Vec<u8>, path: &str, limit: usize) -> Option<&'a [u8]> {
    read_proc(buf, &mut fs::File::open(path).ok()?, limit)
}
/// Writes `/proc/<pid>/<leaf>` into the sampler's reused path buffer: no `format!` per read.
fn proc_path<'a>(path: &'a mut String, pid: u32, leaf: &str) -> &'a str {
    path.clear();
    let _ = write!(path, "/proc/{pid}/{leaf}");
    path.as_str()
}
/// Fills `out` with the pids listed in `/proc`, ascending and unique, reusing its capacity. The
/// entries are read through one descriptor with no `String` or `OsString` per entry. `false` when
/// `/proc` cannot be opened or read; `out` is then incomplete and must not be used.
fn listed_pids_into(out: &mut Vec<u32>) -> bool {
    out.clear();
    let Ok(fd) = rustix::fs::open(
        "/proc",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return false;
    };
    let Ok(dir) = rustix::fs::Dir::new(fd) else {
        return false;
    };
    for entry in dir {
        let Ok(entry) = entry else {
            return false;
        };
        if let Some(pid) = parse_pid_entry(entry.file_name().to_bytes()) {
            out.push(pid);
        }
    }
    out.sort_unstable();
    out.dedup();
    true
}
/// mtime of a procfs file as `(secs, nanos)` since the Unix epoch. Procfs sets it when the task
/// is created, so it is a stable identity token for a pid; `None` means the entry is gone.
/// Probed only where a static refresh was already due: one `stat` replaces two file reads.
fn stat_mtime(file: &fs::File) -> Option<(u64, u64)> {
    let modified = file.metadata().ok()?.modified().ok()?;
    let since = modified.duration_since(UNIX_EPOCH).ok()?;
    Some((since.as_secs(), u64::from(since.subsec_nanos())))
}
fn sanitize(text: &str, max_chars: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max_chars)
        .collect()
}
/// Real UID (first `Uid:` field) of `/proc/<pid>/status`; `u32::MAX` when unknown.
pub fn parse_uid(status: &str) -> u32 {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap_or(u32::MAX)
}
/// Sanitized `cmdline` text into the sampler's reused `command_text`: control bytes (the NUL
/// argument separators included) become spaces, and at most 180 chars are kept. Empty when the
/// read fails, so the caller falls back to the bracketed name.
fn command_into(scratch: &mut Vec<u8>, path: &mut String, text: &mut String, pid: u32) {
    const COMMAND_CHARS: usize = 180;
    text.clear();
    let Some(bytes) = read_proc_prefix(scratch, proc_path(path, pid, "cmdline"), COMMAND_CHARS * 4)
    else {
        return;
    };
    for ch in String::from_utf8_lossy(bytes).chars().take(COMMAND_CHARS) {
        text.push(if ch.is_control() { ' ' } else { ch });
    }
}
fn memory(text: &str) -> (u64, u64, u64, u64) {
    // One pass over the counters we need: no per-sample HashMap of every field.
    let (mut total, mut swap_total, mut swap_free) = (0_u64, 0, 0);
    let (mut free, mut buffers, mut cached) = (0_u64, 0, 0);
    let mut available = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let Some(kib) = value
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
        else {
            continue;
        };
        match key {
            "MemTotal" => total = kib,
            "MemAvailable" => available = Some(kib),
            "MemFree" => free = kib,
            "Buffers" => buffers = kib,
            "Cached" => cached = kib,
            "SwapTotal" => swap_total = kib,
            "SwapFree" => swap_free = kib,
            _ => {}
        }
    }
    // Kernels before 3.14, some containers and sandboxed procfs mounts omit `MemAvailable`.
    // Reporting 0 there made every sample look fully used; approximate it from the counters
    // every kernel has, and never exceed the total.
    let fallback = free
        .saturating_add(buffers)
        .saturating_add(cached)
        .min(total);
    let available = available.unwrap_or(fallback);
    (
        total,
        total.saturating_sub(available),
        swap_total,
        swap_total.saturating_sub(swap_free),
    )
}
/// Whether an interface counts its own bytes. Wired (`eth*`, `en*`), wireless (`wl*`) and cellular
/// modems (`ww*`: `wwan0`, predictable `wwp*`) do; loopback, bridges, veths and tunnels are left out
/// because their bytes re-cross a physical NIC (or never leave the host). Virtual names outside
/// these prefixes are excluded too.
fn is_physical_interface(name: &str) -> bool {
    ["eth", "en", "wl", "ww"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Byte totals of the physical interfaces in `/proc/net/dev`, and how many interfaces they sum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetTotals {
    pub rx: u64,
    pub tx: u64,
    pub interfaces: usize,
}

/// Received and transmitted byte totals of physical interfaces in `/proc/net/dev`.
pub fn parse_net_dev(text: &str) -> NetTotals {
    text.lines()
        .skip(2)
        .filter_map(|line| {
            let (name, counters) = line.rsplit_once(':')?;
            if !is_physical_interface(name.trim()) {
                return None;
            }
            let mut fields = counters.split_whitespace();
            let rx = fields.next()?.parse::<u64>().ok()?;
            let tx = fields.nth(7)?.parse::<u64>().ok()?;
            Some((rx, tx))
        })
        .fold(NetTotals::default(), |totals, (rx, tx)| NetTotals {
            rx: totals.rx.saturating_add(rx),
            tx: totals.tx.saturating_add(tx),
            interfaces: totals.interfaces + 1,
        })
}

/// Receive and transmit rates in bytes per second between two samples of the physical totals.
/// `None` when the interface count changed: a NIC that appeared (dock, USB adapter, modem) carries its
/// whole lifetime counter, which would land in one interval as a spike, and one that vanished would
/// read as a drop. `None` too when no time passed. A counter that went backwards yields 0. A swap of
/// one interface for another in the same tick is not detected; it is rare and only costs one spike.
pub fn net_rates(prev: &NetTotals, now: &NetTotals, seconds: f64) -> Option<(f64, f64)> {
    if prev.interfaces != now.interfaces || seconds <= 0.0 {
        return None;
    }
    Some((
        now.rx.saturating_sub(prev.rx) as f64 / seconds,
        now.tx.saturating_sub(prev.tx) as f64 / seconds,
    ))
}
/// Uid to name from `/etc/passwd` only. Accounts served by NSS alone (SSSD, LDAP, systemd dynamic
/// users) are not listed here and keep showing their number: a known limit, not a retry target.
fn user_names() -> HashMap<u32, Arc<str>> {
    // /etc/passwd is read by the worker, not on each frame or in the UI callback. Every
    // process of one uid shares the single `Arc<str>` name.
    fs::read_to_string("/etc/passwd")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(':');
            let name: Arc<str> = fields.next()?.into();
            let _password = fields.next()?;
            let uid = fields.next()?.parse::<u32>().ok()?;
            Some((uid, name))
        })
        .collect()
}
/// The three load averages joined with single spaces, built in place (no `Vec` per sample).
fn load_summary(text: &str) -> String {
    let mut out = String::with_capacity(24);
    for (index, field) in text.split_whitespace().take(3).enumerate() {
        if index > 0 {
            out.push(' ');
        }
        out.push_str(field);
    }
    out
}
/// Uptime from the first `/proc/uptime` field as `Nd HH:MM:SS`; `Unavailable` when unparsable.
fn uptime_text(text: &str) -> String {
    text.split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map_or_else(
            || "Unavailable".into(),
            |secs| {
                let secs = secs as u64;
                format!(
                    "{}d {:02}:{:02}:{:02}",
                    secs / 86400,
                    secs / 3600 % 24,
                    secs / 60 % 60,
                    secs % 60
                )
            },
        )
}
impl Sampler {
    #[cfg(test)]
    pub fn collect(&mut self) -> Snapshot {
        self.collect_gated(&|| false, &|_| true)
    }

    /// Loads the uid table when missing, and re-reads it after a sample missed a uid, at most once
    /// per `USER_REFRESH`. `read` is injected so the rate limit can be tested without `/etc/passwd`.
    fn refresh_users_if_due(
        &mut self,
        now: Instant,
        read: impl FnOnce() -> HashMap<u32, Arc<str>>,
    ) {
        let due = self.user_cache.is_none()
            || (self.user_miss
                && self
                    .user_read_at
                    .is_none_or(|at| now.saturating_duration_since(at) >= USER_REFRESH));
        if due {
            self.user_cache = Some(read());
            self.user_read_at = Some(now);
            self.user_miss = false;
        }
    }

    /// Sample with visibility and viewport gates. `hidden` is checked before any `/proc` read
    /// and again per pid, so a hide landing mid-walk abandons the rest of the table instead of
    /// finishing a walk the caller will discard; an abandoned sample returns the default
    /// snapshot. `detail_needed(pid)` is false for off-screen rows: their due `status`/`cmdline`
    /// probes are deferred (`Cached::detail_pending`) instead of read for rows nobody sees,
    /// while the `stat` read that feeds CPU/RSS still runs on the rotating schedule.
    pub fn collect_gated(
        &mut self,
        hidden: &dyn Fn() -> bool,
        detail_needed: &dyn Fn(u32) -> bool,
    ) -> Snapshot {
        if hidden() {
            return Snapshot::default();
        }
        self.refresh_users_if_due(Instant::now(), user_names);
        let now = load_cpu_into(read_text(&mut self.text, "/proc/stat"), &mut self.cores);
        let (mem_total, mem_used, swap_total, swap_used) =
            memory(read_text(&mut self.text, "/proc/meminfo"));
        let load = load_summary(read_text(&mut self.text, "/proc/loadavg"));
        let uptime = uptime_text(read_text(&mut self.text, "/proc/uptime"));
        let net = parse_net_dev(read_text(&mut self.text, "/proc/net/dev"));
        let sampled = Instant::now();
        let mut result = Snapshot {
            mem_total,
            mem_used,
            swap_total,
            swap_used,
            load,
            uptime,
            cpu_total: self
                .prev_global
                .map_or(0.0, |previous| percent(now, previous)),
            cores: self
                .cores
                .iter()
                .enumerate()
                .map(|(i, cpu)| {
                    self.prev_cores
                        .get(i)
                        .map_or(0.0, |old| percent(*cpu, *old))
                })
                .collect(),
            ..Snapshot::default()
        };
        let cpu_count = self.cores.len().max(1) as f64;
        if self.page_bytes == 0 {
            self.page_bytes = page_size_bytes();
        }
        self.tick = self.tick.saturating_add(1);
        let tick = self.tick;
        // Every sample re-lists `/proc`, as KDE System Monitor and htop do: a new pid is walked at
        // once and an exited one drops out of this walk instead of lagging by several samples. The
        // listing comes out ascending, which the hot-set cursor below relies on.
        if listed_pids_into(&mut self.listing) {
            std::mem::swap(&mut self.pids, &mut self.listing);
        } else {
            // A failed listing keeps the last pid list, minus the pids whose cache entry is gone.
            let tasks = &self.tasks;
            self.pids.retain(|pid| tasks.contains_key(pid));
        }
        result.processes.reserve(self.pids.len());
        // `pids` and `hot` are both ascending, so one forward cursor answers "is this pid hot"
        // for the whole walk: no hash probe per process per sample.
        let mut hot_at = 0_usize;
        for index in 0..self.pids.len() {
            if hidden() {
                return Snapshot::default();
            }
            let pid = self.pids[index];
            while hot_at < self.hot.len() && self.hot[hot_at] < pid {
                hot_at += 1;
            }
            let hot = self.hot.get(hot_at) == Some(&pid);
            let Some(task) =
                self.sample_task(pid, tick, now.total, cpu_count, hot, detail_needed(pid))
            else {
                continue;
            };
            result.threads += u64::from(task.threads);
            if matches!(task.state, 'R' | 'r') {
                result.running += 1;
            }
            result.processes.push(task);
        }
        self.tasks.retain(|_, cached| cached.seen == tick);
        assign_depths(&mut result.processes);
        hot_pids_into(&mut self.hot, &mut self.ranked, &result.processes);
        result.tasks = result.processes.len();
        // A failed or non-UTF-8 read yields (0, 0), and a counter that restarts from zero would be
        // diffed against the old sum: both would write a false baseline and make the next good
        // sample a spike of the whole accumulated total. Keep the old baseline instead; the same
        // goes for the CPU counters, whose failed read has `total == 0`. A changed interface count
        // (see `net_rates`) also re-baselines without a rate for that one interval.
        if net.rx != 0 || net.tx != 0 {
            if let Some((prev, at)) = self.prev_net
                && let Some((rx, tx)) =
                    net_rates(&prev, &net, sampled.duration_since(at).as_secs_f64())
            {
                result.net_rx = rx;
                result.net_tx = tx;
            }
            self.prev_net = Some((net, sampled));
        }
        if now.total != 0 {
            self.prev_global = Some(now);
            // Hand the fresh counters to `prev_cores` and keep the old buffer as next sample's scratch.
            std::mem::swap(&mut self.prev_cores, &mut self.cores);
        }
        result
    }

    /// One task per sample: `stat` every time (CPU and RSS), `status` and `cmdline` only when
    /// the cached static fields are stale. Returns `None` for tasks that vanished mid-read.
    /// `hot` pids are the highest-CPU ones of the last sample: they are re-read every tick, while
    /// a cold pid replays its last sample on the ticks its rotating read is not due.
    fn sample_task(
        &mut self,
        pid: u32,
        tick: u64,
        total: u64,
        cpu_count: f64,
        hot: bool,
        detail_needed: bool,
    ) -> Option<Process> {
        if let Some(cached) = self.tasks.get_mut(&pid)
            && cached.retry_at > tick
        {
            cached.seen = tick;
            return None;
        }
        if !hot
            && !slow_due(pid, tick)
            && let Some(cached) = self.tasks.get_mut(&pid)
            && let Some(last) = cached.last.clone()
        {
            // Non-hot and not due: keep the last sample. Its `seen` tick stays current so the
            // pid is still tracked and vanishes on its next due read.
            cached.seen = tick;
            return Some(last);
        }
        let mut stat = match fs::File::open(proc_path(&mut self.path, pid, "stat")) {
            Ok(stat) => stat,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                let cached = self.tasks.entry(pid).or_default();
                cached.permission_failures = cached.permission_failures.saturating_add(1);
                let delay = permission_backoff_ticks(cached.permission_failures)
                    .min(MAX_PERMISSION_BACKOFF_TICKS);
                cached.retry_at = tick.saturating_add(delay);
                cached.seen = tick;
                return None;
            }
            Err(_) => return None,
        };
        let bytes = read_proc(&mut self.scratch, &mut stat, usize::MAX)?;
        // One probe for the whole due path: the name reuse, the CPU counters and the static
        // fields all live in this entry, so a rotating read costs one map lookup instead of three.
        let cached = self.tasks.entry(pid).or_default();
        cached.permission_failures = 0;
        cached.retry_at = 0;
        // A live pid's `comm` rarely changes: reuse the cached name so the per-tick `stat` read
        // does not rebuild two heap strings for every due task.
        let mut task = parse_stat_with_name(pid, bytes, self.page_bytes, Some(&cached.name))?;
        // Same PID and start time as the previous sample: the delta is meaningful. PID reuse
        // changes the start time, so a recycled PID never inherits the old CPU counter.
        let known = cached.seen != 0 && cached.start == task.start;
        // An unreadable or non-advancing `/proc/stat` total (an open error reads as 0) must not
        // become the baseline: the next sample would divide by the whole uptime and read ~0 %.
        // The old baseline stays, so the next good sample spans both intervals.
        let advanced = total > cached.read_total;
        if known && advanced {
            task.cpu = cpu_percent(
                task.ticks.saturating_sub(cached.ticks),
                total.saturating_sub(cached.read_total),
                cpu_count,
            );
        }
        if advanced || !known {
            cached.read_total = total;
        }
        // `start` is the kernel starttime and the stat inode mtime is stamped at task creation:
        // together they say whether a pid is still the same process. Probe the mtime on first
        // sight, at the hard deadline, or when a deferred detail read resolves: one `stat` replaces
        // the `status` + `cmdline` open/read/close pairs an unchanged pid used to pay on every
        // refresh interval, and a setuid or same-comm exec stays stale for at most 20 ticks.
        let hard_due = tick.saturating_sub(cached.refreshed) >= STATIC_REFRESH_TICKS * 4;
        let pending = cached.detail_pending;
        // A row first seen off-screen never stored an mtime. Its deferred detail read is the first
        // visible sample, so the mtime is probed there too; otherwise a same-start exec would go
        // unseen until the hard deadline.
        let mtime = if !known || hard_due || (pending && detail_needed) {
            stat_mtime(&stat)
        } else {
            cached.stat_mtime
        };
        drop(stat);
        let identity_changed = !known || cached.stat_mtime != mtime;
        let stale = identity_changed || hard_due || cached.name != task.name;
        let due = detail_needed && (detail_due(known, hot, stale) || pending);
        if due {
            if identity_changed || hard_due || pending {
                let status = read_proc_prefix(
                    &mut self.scratch,
                    proc_path(&mut self.path, pid, "status"),
                    STATUS_PREFIX,
                );
                let uid = status
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                    .map_or(u32::MAX, parse_uid);
                let known_user = self
                    .user_cache
                    .as_ref()
                    .and_then(|names| names.get(&uid))
                    .cloned();
                // An unreadable status (uid `u32::MAX`) is not a miss: there is no uid to look up.
                if known_user.is_none() && uid != u32::MAX {
                    self.user_miss = true;
                }
                cached.user = known_user.unwrap_or_else(|| {
                    if uid == u32::MAX {
                        Arc::from("?")
                    } else {
                        Arc::from(uid.to_string())
                    }
                });
                cached.stat_mtime = mtime;
            }
            // exec can replace argv without changing PID/starttime or the inode mtime; a rename
            // still refreshes the command column, and the periodic deadline bounds the rest.
            // The sanitized text goes into one reused buffer, and the shared `Arc<str>` is only
            // rebuilt when the command actually changed.
            command_into(
                &mut self.scratch,
                &mut self.path,
                &mut self.command_text,
                pid,
            );
            let current: &str = &cached.command;
            if self.command_text.trim().is_empty() {
                // Write the fallback into the reused text buffer: no fresh `String` per stale pid.
                self.command_text.clear();
                let _ = write!(self.command_text, "[{}]", task.name);
                let fallback = self.command_text.as_str();
                if current != fallback {
                    cached.command = Arc::from(fallback);
                }
            } else {
                let trimmed = self.command_text.trim();
                if current != trimmed {
                    cached.command = Arc::from(trimmed);
                }
            }
            cached.refreshed = tick;
            cached.detail_pending = false;
        } else if !detail_needed && detail_due(known, hot, stale) {
            // Off-screen row: defer the `status`/`cmdline` probes, keep placeholder detail
            // until a sample that shows the row performs them (see `detail_pending`).
            cached.detail_pending = true;
            if cached.command.is_empty() {
                // Built in the reused text buffer, so the only allocation is the shared `Arc<str>`.
                self.command_text.clear();
                let _ = write!(self.command_text, "[{}]", task.name);
                cached.command = Arc::from(self.command_text.as_str());
            }
            if cached.user.is_empty() {
                cached.user = Arc::from("?");
            }
        }
        if cached.name != task.name {
            cached.name.clone_from(&task.name);
        }
        cached.start = task.start;
        if advanced || !known {
            cached.ticks = task.ticks;
        }
        cached.seen = tick;
        task.user.clone_from(&cached.user);
        task.command.clone_from(&cached.command);
        // Keep the replay copy for every pid, including hot ones: a process that leaves the hot
        // set replays this sample when its first rotating read is not due, and with `Arc<str>`
        // fields the clone is a few refcount bumps. (u26 skipped it for hot pids, which let a
        // process that had been hot replay a sample from before it became hot.)
        cached.last = Some(task.clone());
        Some(task)
    }
}

/// Tree depth from `ppid` links inside the snapshot. Bounded, so a corrupt cycle cannot loop.
/// `processes` must be sorted by pid with no duplicate pids (the sampler's pid walk guarantees
/// it): the parent of each step is then one binary search over the slice, so no per-sample
/// pid→ppid map is built or hashed.
pub fn assign_depths(processes: &mut [Process]) {
    const MAX_DEPTH: u32 = 32;
    for index in 0..processes.len() {
        let pid = processes[index].pid;
        let mut depth = 0;
        let mut parent = processes[index].ppid;
        while depth < MAX_DEPTH {
            let Ok(at) = processes.binary_search_by_key(&parent, |p| p.pid) else {
                break;
            };
            let next = processes[at].ppid;
            if parent == pid || next == parent {
                break;
            }
            depth += 1;
            parent = next;
        }
        processes[index].depth = depth;
    }
}

/// Refuse PID reuse between display and process operation. No shell expansion is possible.
pub fn check_identity(pid: u32, start: u64) -> bool {
    // Identity checks run on the kill and renice paths, so they reuse one path and one read buffer
    // per thread instead of allocating a `format!` string and a `Vec` for every call.
    thread_local! {
        static IDENTITY_SCRATCH: RefCell<(String, Vec<u8>)> =
            RefCell::new((String::with_capacity(32), Vec::with_capacity(STATUS_PREFIX)));
    }
    // One `stat` line is far below this; the bound only stops a pathological read.
    const STAT_LIMIT: usize = 4096;
    IDENTITY_SCRATCH.with(|scratch| {
        let mut scratch = scratch.borrow_mut();
        let (path, buf) = &mut *scratch;
        let path = proc_path(path, pid, "stat");
        let Ok(mut file) = fs::File::open(path) else {
            return false;
        };
        let Some(stat) = read_proc(buf, &mut file, STAT_LIMIT) else {
            return false;
        };
        parse_stat_bytes(pid, stat, 0, None).is_some_and(|current| current.start == start)
    })
}

pub fn change_nice(pid: u32, start: u64, nice: i32) -> Result<(), String> {
    let changed = || "Process exited, PID changed, or priority is invalid".to_owned();
    if !(-20..=19).contains(&nice) {
        return Err(changed());
    }
    let target = i32::try_from(pid)
        .ok()
        .filter(|&pid| pid > 1)
        .and_then(Pid::from_raw)
        .ok_or_else(changed)?;
    if !check_identity(pid, start) {
        return Err(changed());
    }
    // The call `renice -p` makes, issued in this process: no fork, no exec and no PATH lookup on the
    // sampler thread, and one syscall between the identity check and the change (the old `renice`
    // child left a fork+exec window in which a recycled pid could be reniced). Linux has no pidfd form
    // of setpriority, so the pid number is the only handle; a pidfd would prove nothing here.
    rustix::process::setpriority_process(Some(target), nice).map_err(|error| error.to_string())
}

pub fn terminate(pid: u32, start: u64) -> Result<(), String> {
    terminate_with(pid, start, |pid| pidfd_open(pid, PidfdFlags::empty()))
}

/// Unconditional kill, offered only behind its own confirmation.
pub fn kill(pid: u32, start: u64) -> Result<(), String> {
    signal_with(pid, start, Signal::KILL, |pid| {
        pidfd_open(pid, PidfdFlags::empty())
    })
}

fn terminate_with(
    pid: u32,
    start: u64,
    open: impl FnOnce(Pid) -> rustix::io::Result<std::os::fd::OwnedFd>,
) -> Result<(), String> {
    signal_with(pid, start, Signal::TERM, open)
}

fn signal_with(
    pid: u32,
    start: u64,
    signal: Signal,
    open: impl FnOnce(Pid) -> rustix::io::Result<std::os::fd::OwnedFd>,
) -> Result<(), String> {
    let changed = || "Process exited or PID changed".to_owned();
    // The worker shares this process, and the session/group leaders end the terminal session. The
    // UI refuses these too; refusing here keeps the guard when a stale request reaches the worker.
    let group = rustix::process::getpgrp().as_raw_nonzero().get() as u32;
    let session =
        rustix::process::getsid(None).map_or(group, |sid| sid.as_raw_nonzero().get() as u32);
    if pid == std::process::id() || pid == group || pid == session {
        return Err("Refusing to signal this process or its session".to_owned());
    }
    let target = i32::try_from(pid)
        .ok()
        .filter(|&pid| pid > 1)
        .and_then(Pid::from_raw)
        .ok_or_else(changed)?;
    if !check_identity(pid, start) {
        return Err(changed());
    }

    match open(target) {
        Ok(pidfd) => {
            // Open first, then check again: a successful signal uses the pinned identity,
            // even if the numeric PID is recycled after this check.
            if !check_identity(pid, start) {
                return Err(changed());
            }
            match pidfd_send_signal(&pidfd, signal) {
                Err(Errno::NOSYS) => {}
                result => {
                    // SIGTERM to a stopped (Ctrl-Z) process stays queued until SIGCONT, so the
                    // confirmed Terminate would report success and change nothing. CONT is a no-op
                    // for a running process.
                    if result.is_ok() && signal == Signal::TERM {
                        let _ = pidfd_send_signal(&pidfd, Signal::CONT);
                    }
                    return result.map_err(|error| error.to_string());
                }
            }
        }
        Err(Errno::NOSYS) => {}
        Err(error) => return Err(error.to_string()),
    }

    // Old kernels lack pidfds. Keep the remaining numeric-PID race as small as possible.
    if !check_identity(pid, start) {
        return Err(changed());
    }
    kill_process(target, signal).map_err(|error| error.to_string())?;
    // The pidfd path above sends CONT after TERM so a stopped (Ctrl-Z) target actually dies. Without
    // pidfds this path must do the same, and only while the identity still holds, so CONT never
    // resumes a recycled PID's stopped process.
    if signal == Signal::TERM && check_identity(pid, start) {
        let _ = kill_process(target, Signal::CONT);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_pressure_starts_below_five_percent_available() {
        assert!(!under_memory_pressure(0, 0), "no reading is not pressure");
        assert!(!under_memory_pressure(1000, 949));
        assert!(under_memory_pressure(1000, 950));
        assert!(under_memory_pressure(1000, 1000));
        assert!(!under_memory_pressure(u64::MAX, 0));
        assert!(
            under_memory_pressure(u64::MAX, u64::MAX),
            "saturating math must not wrap"
        );
    }

    #[test]
    fn stretched_interval_backs_off_only_under_pressure() {
        let base = Duration::from_secs(1);
        assert_eq!(stretched_interval(base, false), base);
        assert_eq!(stretched_interval(base, true), Duration::from_secs(3));
        assert_eq!(stretched_interval(Duration::MAX, true), Duration::MAX);
    }

    #[test]
    fn signal_refuses_own_process_and_session_before_any_send() {
        assert!(kill(std::process::id(), 0).is_err());
        assert!(terminate(std::process::id(), 0).is_err());
        let group = rustix::process::getpgrp().as_raw_nonzero().get() as u32;
        assert!(terminate(group, 0).is_err());
    }

    #[test]
    fn check_identity_accepts_only_the_live_start_time_and_reuses_buffers() {
        let pid = std::process::id();
        let text = fs::read_to_string("/proc/self/stat").unwrap();
        let start = parse_stat(pid, &text, 0).expect("self stat").start;
        // Two calls on one thread exercise the reused path and read buffers.
        assert!(check_identity(pid, start));
        assert!(check_identity(pid, start));
        assert!(!check_identity(pid, start.wrapping_add(1)));
        assert!(!check_identity(u32::MAX - 1, start));
    }

    #[test]
    fn pidfd_unavailable_rechecks_identity_before_fallback() {
        let mut child = std::process::Command::new("/bin/cat")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let start = child_start(pid);
        let result = terminate_with(pid, start, |_| {
            child.kill().unwrap();
            child.wait().unwrap();
            Err(Errno::NOSYS)
        });
        assert_eq!(result, Err("Process exited or PID changed".into()));
    }

    #[test]
    fn terminate_refuses_stale_identity_and_signals_the_matching_child() {
        use std::os::unix::process::ExitStatusExt;
        let mut child = std::process::Command::new("/bin/cat")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let start = child_start(pid);
        let stale = terminate(pid, start ^ 1);
        let valid = terminate(pid, start);
        // Closing stdin also lets the child exit if signaling failed.
        let status = child.wait().unwrap();
        assert_eq!(stale, Err("Process exited or PID changed".into()));
        assert_eq!(valid, Ok(()));
        assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
        assert!(terminate(1, 0).is_err());
        assert!(terminate(u32::MAX, 0).is_err());
    }

    #[test]
    fn fallback_terminate_resumes_a_stopped_child() {
        use std::os::unix::process::ExitStatusExt;
        let mut child = std::process::Command::new("/bin/cat")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let start = child_start(pid);
        kill_process(Pid::from_raw(pid as i32).unwrap(), Signal::STOP).unwrap();
        // No pidfd: the numeric-PID path must send SIGCONT after SIGTERM, or the stopped child
        // would never see the queued TERM and `wait` would not return.
        let result = terminate_with(pid, start, |_| Err(Errno::NOSYS));
        let status = child.wait().unwrap();
        assert_eq!(result, Ok(()));
        assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
    }

    fn child_start(pid: u32) -> u64 {
        let stat = fs::read(format!("/proc/{pid}/stat")).unwrap();
        parse_stat_bytes(pid, &stat, 0, None).unwrap().start
    }
    #[test]
    fn cpu_percent_is_zero_without_elapsed_ticks() {
        assert_eq!(cpu_percent(50, 0, 4.0), 0.0);
        assert!((cpu_percent(25, 100, 4.0) - 100.0).abs() < 1e-9);
    }
    #[test]
    fn parse_stat_handles_spaces_and_closing_paren_in_command() {
        let mut fields = vec!["S".to_string(); 22];
        fields[1] = "1".into();
        fields[11] = "120".into();
        fields[12] = "30".into();
        fields[15] = "25".into();
        fields[16] = "5".into();
        fields[17] = "2".into();
        fields[19] = "999999".into();
        fields[20] = "1048576".into();
        fields[21] = "512".into();
        let line = format!("23 (some ) process) {}", fields.join(" "));
        let p = parse_stat(23, &line, 4096).expect("parse");
        assert_eq!(&*p.name, "some ) process");
        assert_eq!(
            (
                p.start, p.priority, p.nice, p.threads, p.virt_kib, p.rss_kib
            ),
            (999_999, 25, 5, 2, 1024, 2048)
        );
    }
    /// The pre-change parser: `VmRSS` and `Uid` read from `/proc/<pid>/status`. Kept as the reference.
    fn legacy_status(text: &str) -> (u32, u64) {
        let (mut uid, mut rss) = (u32::MAX, 0);
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("Uid:") {
                uid = v
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(u32::MAX);
            } else if let Some(v) = line.strip_prefix("VmRSS:") {
                rss = v
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            }
        }
        (uid, rss)
    }
    #[test]
    fn stat_rss_and_status_uid_match_the_legacy_parser() {
        // Fixture /proc/<pid>/stat and /proc/<pid>/status (RSS 1030 pages, VSZ 6291456 bytes).
        let stat = "4242 (fire fox) S 1 4242 4242 0 -1 4194560 1 0 0 0 150 30 0 0 20 0 7 0 555 6291456 1030 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0";
        let status = "Name:\tfire fox\nUid:\t1000\t1000\t1000\t1000\nVmRSS:\t    4120 kB\n";
        let task = parse_stat(4242, stat, 4096).expect("parse");
        let (uid, rss) = legacy_status(status);
        assert_eq!((task.rss_kib, parse_uid(status)), (rss, uid));
        assert_eq!(
            (
                uid,
                task.name.as_ref(),
                task.start,
                task.virt_kib,
                task.threads
            ),
            (1000, "fire fox", 555, 6144, 7)
        );
        assert_eq!(parse_stat(4242, stat, 16384).expect("parse").rss_kib, 16480);
        // A task that vanished between the two reads keeps the legacy "unknown" defaults.
        assert_eq!(parse_uid(""), legacy_status("").0);
        assert_eq!(parse_uid(""), u32::MAX);
    }
    #[test]
    fn unchanged_comm_reuses_the_cached_name_arc() {
        let stat = "4242 (fire fox) S 1 4242 4242 0 -1 4194560 1 0 0 0 150 30 0 0 20 0 7 0 555 6291456 1030 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0";
        let cached: Arc<str> = "fire fox".into();
        let reused =
            parse_stat_with_name(4242, stat.as_bytes(), 4096, Some(&cached)).expect("parse");
        assert!(Arc::ptr_eq(&reused.name, &cached));
        // A different cached name is ignored and the parsed comm still wins.
        let stale: Arc<str> = "old name".into();
        let renamed =
            parse_stat_with_name(4242, stat.as_bytes(), 4096, Some(&stale)).expect("parse");
        assert_eq!(&*renamed.name, "fire fox");
        assert!(!Arc::ptr_eq(&renamed.name, &stale));
    }
    #[test]
    fn byte_parser_keeps_a_non_utf8_comm_and_signed_nice() {
        // `comm` with a raw 0x80 byte: the old whole-file `from_utf8` rejected the process.
        let mut stat = b"4242 (odd\x80name) S 1 4242 4242 0 -1 4194560 1 0 0 0 150 30 0 0 20 0 7 0 555 6291456 1030 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0".to_vec();
        stat.push(b'\n');
        let task = parse_stat_bytes(4242, &stat, 4096, None).expect("parse");
        assert_eq!(task.pid, 4242);
        assert_eq!(task.ppid, 1);
        assert!(task.name.contains("odd"));
        // A negative nice value survives the byte scanner.
        let text = "42 (a) R 1 42 42 0 -1 0 0 0 0 0 1 2 0 0 20 -5 1 0 100 0 5 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0";
        let negative = parse_stat_bytes(42, text.as_bytes(), 4096, None).expect("parse");
        assert_eq!(negative.nice, -5);
        assert_eq!(negative.priority, 20);
        // Truncated fields are rejected, not half-filled.
        assert!(parse_stat_bytes(42, b"42 (a) R 1", 4096, None).is_none());
    }
    #[test]
    fn sampling_never_counts_process_reuse_as_cpu_usage() {
        let old = (31_u64, 100_u64);
        let new = (32_u64, 200_u64);
        assert_ne!(old.0, new.0);
        assert_eq!(
            percent(
                Cpu {
                    total: 100,
                    busy: 50
                },
                Cpu {
                    total: 100,
                    busy: 50
                }
            ),
            0.0
        );
    }
    #[test]
    fn cpu_share_is_the_busy_delta_over_the_total_delta() {
        // 150 busy ticks out of 200 elapsed is 75% of one core.
        assert!(
            (percent(
                Cpu {
                    total: 1_200,
                    busy: 550
                },
                Cpu {
                    total: 1_000,
                    busy: 400
                }
            ) - 75.0)
                .abs()
                < 1e-9
        );
        // A counters file that went backwards saturates instead of underflowing.
        assert_eq!(
            percent(Cpu { total: 5, busy: 5 }, Cpu { total: 9, busy: 9 }),
            0.0
        );
    }
    #[test]
    fn net_dev_totals_skip_loopback_and_header() {
        let text = "Inter-|   Receive |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes\n    lo: 500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n  eth0: 1000 10 0 0 0 0 0 0 250 3 0 0 0 0 0 0\n wlan0: 24 1 0 0 0 0 0 0 6 1 0 0 0 0 0 0\n";
        assert_eq!(
            parse_net_dev(text),
            NetTotals {
                rx: 1024,
                tx: 256,
                interfaces: 2
            }
        );
        assert_eq!(parse_net_dev(""), NetTotals::default());
    }
    #[test]
    fn net_dev_totals_count_only_physical_interfaces() {
        let text = "Inter-|   Receive |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes\n    lo: 500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n docker0: 700 7 0 0 0 0 0 0 800 8 0 0 0 0 0 0\n  br-1f2e: 300 3 0 0 0 0 0 0 300 3 0 0 0 0 0 0\n veth1a2b: 200 2 0 0 0 0 0 0 200 2 0 0 0 0 0 0\n virbr0: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\n     wg0: 900 9 0 0 0 0 0 0 900 9 0 0 0 0 0 0\n  enp3s0: 1000 10 0 0 0 0 0 0 250 3 0 0 0 0 0 0\n";
        assert_eq!(
            parse_net_dev(text),
            NetTotals {
                rx: 1000,
                tx: 250,
                interfaces: 1
            }
        );
    }
    #[test]
    fn net_dev_totals_count_cellular_modem() {
        let text = "Inter-|   Receive |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes\n    lo: 500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n  wwan0: 4000 4 0 0 0 0 0 0 2000 2 0 0 0 0 0 0\n wwp0s20u4: 100 1 0 0 0 0 0 0 50 1 0 0 0 0 0 0\n";
        assert_eq!(
            parse_net_dev(text),
            NetTotals {
                rx: 4100,
                tx: 2050,
                interfaces: 2
            }
        );
    }
    #[test]
    fn net_rates_hold_only_for_a_stable_interface_set() {
        let before = NetTotals {
            rx: 100,
            tx: 10,
            interfaces: 2,
        };
        let after = NetTotals {
            rx: 300,
            tx: 30,
            interfaces: 2,
        };
        assert_eq!(net_rates(&before, &after, 2.0), Some((100.0, 10.0)));
        // A NIC appearing brings its lifetime counter: no rate for that interval.
        let docked = NetTotals {
            rx: 5_000_000_000,
            tx: 1_000_000_000,
            interfaces: 3,
        };
        assert_eq!(net_rates(&after, &docked, 1.0), None);
        // A NIC leaving changes the set too.
        assert_eq!(net_rates(&docked, &after, 1.0), None);
        assert_eq!(net_rates(&before, &after, 0.0), None);
        // A counter that went backwards (driver reset) reads as zero, not a wrap.
        assert_eq!(net_rates(&after, &before, 1.0), Some((0.0, 0.0)));
    }
    #[test]
    fn user_table_refresh_is_rate_limited_to_misses() {
        let mut sampler = Sampler::default();
        let start = Instant::now();
        let mut reads = 0_u32;
        sampler.refresh_users_if_due(start, || {
            reads += 1;
            HashMap::new()
        });
        assert_eq!(reads, 1, "the first sample loads the table");
        sampler.refresh_users_if_due(start + Duration::from_secs(60), || {
            reads += 1;
            HashMap::new()
        });
        assert_eq!(reads, 1, "no miss means no re-read");
        sampler.user_miss = true;
        sampler.refresh_users_if_due(start + Duration::from_secs(10), || {
            reads += 1;
            HashMap::new()
        });
        assert_eq!(reads, 1, "a miss inside the 30 s window waits");
        sampler.refresh_users_if_due(start + Duration::from_secs(30), || {
            reads += 1;
            HashMap::new()
        });
        assert_eq!(reads, 2, "a miss after 30 s re-reads once");
        assert!(!sampler.user_miss);
    }
    #[test]
    fn load_summary_joins_the_three_averages_without_a_vec() {
        assert_eq!(
            load_summary("0.52 0.58 0.59 1/1234 5678\n"),
            "0.52 0.58 0.59"
        );
        assert_eq!(load_summary("0.10 0.20\n"), "0.10 0.20");
        assert_eq!(load_summary(""), "");
    }
    #[test]
    fn priorities_are_bounded_without_unsigned_overflow() {
        assert!(change_nice(0, 0, -21).is_err());
        assert!(change_nice(0, 0, 20).is_err());
        assert!(!check_identity(u32::MAX, 0));
    }
    #[test]
    fn can_sample_procfs_without_panicking_on_exiting_tasks() {
        let _ = Sampler::default().collect();
    }
    #[test]
    fn pid_entries_accept_digits_and_reject_procfs_names() {
        assert_eq!(parse_pid_entry(b"1"), Some(1));
        assert_eq!(parse_pid_entry(b"4194304"), Some(4_194_304));
        let rejected: [&[u8]; 8] = [
            b".",
            b"..",
            b"self",
            b"thread-self",
            b"sys",
            b"",
            b"12a",
            b"4294967296",
        ];
        for name in rejected {
            assert_eq!(
                parse_pid_entry(name),
                None,
                "{}",
                String::from_utf8_lossy(name)
            );
        }
    }
    #[test]
    fn proc_prefix_caps_the_read_and_reuses_the_buffer() {
        let mut buf = Vec::with_capacity(64);
        let ptr = buf.as_ptr();
        assert_eq!(
            read_proc_prefix(&mut buf, "/proc/self/status", 5),
            Some(b"Name:".as_slice())
        );
        assert_eq!(
            read_proc_prefix(&mut buf, "/proc/self/status", 4),
            Some(b"Name".as_slice())
        );
        assert_eq!(buf.as_ptr(), ptr);
    }
    #[test]
    fn every_sample_lists_proc_ascending_and_sees_this_process() {
        let mut listing = Vec::new();
        assert!(listed_pids_into(&mut listing));
        assert!(listing.contains(&std::process::id()));
        assert!(listing.windows(2).all(|pair| pair[0] < pair[1]));
        let mut sampler = Sampler::default();
        let pid = std::process::id();
        assert!(sampler.collect().processes.iter().any(|p| p.pid == pid));
        assert!(sampler.collect().processes.iter().any(|p| p.pid == pid));
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    /// utime + stime of this process in clock ticks (`CLK_TCK` is 100 on Linux targets `FlameWM` ships for).
    fn self_cpu_ticks() -> u64 {
        let text = fs::read_to_string("/proc/self/stat").unwrap_or_default();
        let fields: Vec<&str> = text
            .rsplit_once(')')
            .map(|(_, rest)| rest.split_whitespace().collect())
            .unwrap_or_default();
        match (fields.get(11), fields.get(12)) {
            (Some(u), Some(s)) => u.parse::<u64>().unwrap_or(0) + s.parse::<u64>().unwrap_or(0),
            _ => 0,
        }
    }
    /// cargo test -p flamewm-task-manager --release `bench_sampler` -- --ignored --nocapture
    #[test]
    #[ignore = "measurement only"]
    fn bench_sampler_cpu_per_sample() {
        const SAMPLES: u32 = 600;
        let mut sampler = Sampler::default();
        let _ = std::hint::black_box(sampler.collect());
        let before = self_cpu_ticks();
        let started = Instant::now();
        let mut processes = 0;
        for _ in 0..SAMPLES {
            let snapshot = sampler.collect();
            processes = snapshot.processes.len();
            std::hint::black_box(&snapshot);
        }
        let wall = started.elapsed().as_secs_f64() * 1000.0 / f64::from(SAMPLES);
        let cpu = self_cpu_ticks().saturating_sub(before) as f64 * 10.0 / f64::from(SAMPLES);
        println!(
            "bench samples={SAMPLES} processes={processes} cpu_ms_per_sample={cpu:.3} wall_ms_per_sample={wall:.3}"
        );
    }
}

#[cfg(test)]
mod tree_tests {
    use super::*;

    fn proc_at(pid: u32, ppid: u32) -> Process {
        Process {
            pid,
            ppid,
            ..Process::default()
        }
    }

    #[test]
    fn stat_parses_parent_pid_after_comm_with_parens() {
        let text = "42 (a (b) c) S 7 42 42 0 -1 0 0 0 0 0 1 2 0 0 20 0 1 0 100 0 5 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0";
        let p = parse_stat(42, text, 4096).expect("parse");
        assert_eq!(p.ppid, 7);
        assert_eq!(&*p.name, "a (b) c");
    }

    #[test]
    fn depths_follow_parent_chain_and_stop_at_missing_or_cyclic_parents() {
        let mut list = vec![
            proc_at(1, 0),
            proc_at(10, 1),
            proc_at(11, 10),
            proc_at(20, 999),
            proc_at(30, 31),
            proc_at(31, 30),
        ];
        assign_depths(&mut list);
        let depth = |pid| list.iter().find(|p| p.pid == pid).unwrap().depth;
        assert_eq!(depth(1), 0);
        assert_eq!(depth(10), 1);
        assert_eq!(depth(11), 2);
        assert_eq!(depth(20), 0);
        assert!(depth(30) <= 32 && depth(31) <= 32);
    }
}

#[cfg(test)]
mod sampling_schedule_tests {
    use super::*;

    fn process(pid: u32, cpu: f64) -> Process {
        Process {
            pid,
            cpu,
            ..Process::default()
        }
    }

    #[test]
    fn every_pid_gets_a_rotating_read_within_slow_ticks() {
        for pid in [1_u32, 2, 3, 4, 5, 1_234, 99_999] {
            let due = (1..=SLOW_TICKS).filter(|tick| slow_due(pid, *tick)).count();
            assert_eq!(
                due, 1,
                "pid {pid} must be due exactly once per {SLOW_TICKS} ticks"
            );
        }
    }

    #[test]
    fn pid_list_stays_sorted_and_unique_across_samples() {
        let mut sampler = Sampler::default();
        let _ = sampler.collect();
        let _ = sampler.collect();
        assert_ne!(sampler.pids, [] as [u32; 0]);
        assert!(
            sampler.pids.windows(2).all(|pair| pair[0] < pair[1]),
            "the walk keeps one ascending, duplicate-free pid list"
        );
    }

    #[test]
    fn cpu_percent_scales_by_span_since_last_read() {
        // 50 process ticks over 100 global ticks on a 4-cpu box is 50% of one cpu x4 = 200%.
        assert!((cpu_percent(50, 100, 4.0) - 200.0).abs() < 1e-9);
        // Same process read after two intervals: the span doubles, so the percentage halves.
        assert!((cpu_percent(50, 200, 4.0) - 100.0).abs() < 1e-9);
        assert_eq!(
            cpu_percent(10, 0, 4.0),
            0.0,
            "zero span reports 0, never NaN"
        );
    }

    #[test]
    fn hot_set_is_the_highest_cpu_pids_and_bounded() {
        let mut processes: Vec<Process> = (0..(HOT_COUNT as u32 + 10))
            .map(|pid| process(pid, f64::from(pid)))
            .collect();
        let mut hot = Vec::new();
        let mut ranked = Vec::new();
        hot_pids_into(&mut hot, &mut ranked, &processes);
        assert_eq!(hot.len(), HOT_COUNT);
        assert!(hot.contains(&(HOT_COUNT as u32 + 9)));
        assert!(!hot.contains(&0));
        assert!(hot.windows(2).all(|pair| pair[0] < pair[1]), "ascending");
        processes.truncate(3);
        hot_pids_into(&mut hot, &mut ranked, &processes);
        assert_eq!(hot.len(), 3);
    }
}

#[cfg(test)]
mod detail_due_tests {
    use super::*;

    #[test]
    fn new_pids_always_read_detail_even_when_cold() {
        assert!(detail_due(false, false, true));
        assert!(detail_due(false, true, true));
    }

    #[test]
    fn cold_known_pids_keep_cached_detail_even_when_stale() {
        assert!(!detail_due(true, false, true));
        assert!(!detail_due(true, false, false));
    }

    #[test]
    fn hot_known_pids_read_detail_only_when_stale() {
        assert!(detail_due(true, true, true));
        assert!(!detail_due(true, true, false));
    }

    #[test]
    fn hot_set_rotation_refreshes_a_cold_pid_that_climbs_in() {
        // A cold pid keeps `stale` true from its missed deadline, so its first hot tick reads.
        let stale_while_cold = true;
        assert!(!detail_due(true, false, stale_while_cold));
        assert!(detail_due(true, true, stale_while_cold));
    }
}
