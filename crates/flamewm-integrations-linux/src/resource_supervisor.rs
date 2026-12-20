//! Supervisor-minted mutation authority.
//!
//! This is the only module that can construct a `RecoveryProof` or a `HotGroupProof`. Authority
//! is minted only when every condition holds at mint time: the user-wide journal lock is taken
//! without waiting, the kernel boot identity is read, the systemd manager capability is verified,
//! the logind session is authenticated as an active local session of this process, and a sweep of
//! the journal leaves no record and no conflict. Quotas additionally need the profile opt-in and a
//! worker cgroup that holds only this process. Every uncertainty refuses, and a refusal changes
//! nothing beyond the sweep's own atomic journal and restore operations.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_api::resource_policy::UnitId;
use flamewm_api::resource_worker::Prefs;
use flamewm_platform::resource_journal::{Journal, LockGuard, SessionMarker};
use flamewm_platform::resource_lease::RestoreStep;
use flamewm_platform::resource_recovery::{Observation, SweepIo, SweepReport, run_sweep};
use rustix::fs::{Mode, OFlags};

use crate::process_identity::{lineage, read_identity};
use crate::resource_backend::{
    Capabilities, MutationGate, Op, Outcome, QuotaGate, ReadAccess, ResourceBackend, RestoreGate,
    SYSTEMD_QUOTA_MIN_VERSION,
};
use crate::resource_facts::CGROUP_ROOT;

const BOOT_ID_PATH: &str = "/proc/sys/kernel/random/boot_id";
const AUDIT_SESSION_PATH: &str = "/proc/self/sessionid";
const SELF_CGROUP_PATH: &str = "/proc/self/cgroup";
const LOGIND_SESSIONS: &str = "/run/systemd/sessions";
const BOOT_ID_MAX: usize = 64;
const BOOT_ID_MAX_BYTES: u64 = 64;
const SMALL_FILE_MAX_BYTES: u64 = 4_096;
const PROCS_MAX_BYTES: u64 = 4_096;
/// The kernel reports an unset audit session identifier as `u32::MAX`.
const AUDIT_SESSION_UNSET: u32 = u32::MAX;
const WORKER_UNIT_PREFIX: &str = "flamewm-";
const UNIT_SUFFIX: &str = ".service";
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
/// Matches the backend's per-operation deadline, so a silent manager refuses within one window.
const PROBE_TIMEOUT_MS: u64 = 5_000;
/// First pause between version-probe polls, doubled up to [`PROBE_PAUSE_MAX`]. A probe answered
/// on the first turn costs nothing extra; a silent manager is checked a few dozen times, not
/// five hundred, before the timeout refuses it.
const PROBE_PAUSE: Duration = Duration::from_millis(10);
const PROBE_PAUSE_MAX: Duration = Duration::from_millis(50);

/// Why mutation authority was refused. Every refusal leaves the gates unissued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The user disabled resource control.
    Disabled,
    /// The journal lock is held by another writer or cannot be acquired.
    JournalLocked,
    /// The kernel boot identity could not be read or validated.
    BootIdentity,
    /// The systemd user manager or cgroup delegation is not verified.
    ManagerCapability,
    /// The logind session is not an authenticated active local session of this process.
    SessionIdentity,
    /// The sweep failed, was not fully observed, or changed external state.
    Sweep,
    /// Journal records remain after the sweep.
    Leftovers,
    /// A required file or directory could not be read safely.
    Io,
    /// The worker cgroup is not an isolated service holding only this process.
    IsolatedGroup,
}

/// A refused supervision attempt. Once the session token is known it carries the session marker,
/// so the caller must keep this value alive for the process lifetime. Dropping it earlier would
/// let a second compositor of the same session sweep and restore this session's leases.
pub struct Refused {
    reason: Refusal,
    /// Liveness mark held from the sweep onward; `None` when refused before the token existed.
    _session: Option<SessionMarker>,
}

impl Refused {
    /// The condition that was not positively verified.
    #[must_use]
    pub fn reason(&self) -> Refusal {
        self.reason
    }

    fn holding(reason: Refusal, session: SessionMarker) -> Self {
        Self {
            reason,
            _session: Some(session),
        }
    }
}

impl From<Refusal> for Refused {
    fn from(reason: Refusal) -> Self {
        Self {
            reason,
            _session: None,
        }
    }
}

/// Proof that supervised recovery completed for this session. Constructible only in this module.
pub struct RecoveryProof {
    _seal: Seal,
}

/// Proof that restore authority was minted for one sweep. Constructible only in this module.
pub struct RestoreProof {
    _seal: Seal,
}

/// Proof that this process is the only member of its isolated worker cgroup.
/// Constructible only in this module.
pub struct HotGroupProof {
    _seal: Seal,
}

/// Zero-sized seal whose private visibility keeps proof construction inside this module.
struct Seal;

/// Mutation authority minted by [`supervise`].
pub struct Authority {
    gate: MutationGate,
    /// Restore-only authority for clearing this session's leases. It cannot create a cap.
    restore: RestoreGate,
    quota: Option<QuotaGate>,
    /// Owning session token written into every lease record this session creates.
    session_token: u64,
    /// Keeps this session's liveness marker locked for the authority's lifetime.
    _session: SessionMarker,
}

impl Authority {
    /// The recovery-proven mutation gate.
    #[must_use]
    pub fn gate(&self) -> &MutationGate {
        &self.gate
    }

    /// The session token this authority stamps on lease records.
    #[must_use]
    pub fn session_token(&self) -> u64 {
        self.session_token
    }

    /// The restore-only gate. Restoring a quota with it needs no [`QuotaGate`].
    #[must_use]
    pub fn restore(&self) -> &RestoreGate {
        &self.restore
    }

    /// The quota gate, present only with a profile opt-in and an isolated worker cgroup.
    #[must_use]
    pub fn quota(&self) -> Option<&QuotaGate> {
        self.quota.as_ref()
    }
}

/// Mints mutation authority, or refuses without issuing any gate.
///
/// The journal lock is held from the sweep through the final journal check, so no other
/// `FlameWM` writer can interleave. The manager version is probed through `backend` with read-only
/// access before the capability check, so no mutation gate is needed to learn it. Once the
/// capabilities and session are verified, a [`RestoreGate`] is minted and handed to `sweep_io`,
/// which builds the only sweep backend allowed to restore. The sweep runs through an auditing
/// wrapper that refuses any ambiguous observation, boot mismatch, conflict or restore failure.
///
/// `origin` is the monotonic clock origin shared with every backend this process drives. Callers
/// must pass the same origin to any backend they keep using afterwards, because backend deadlines
/// are measured against the timestamps passed to `poll`.
///
/// # Errors
/// Returns the first condition that is not positively verified. Every refusal after the session
/// token is known returns the session marker inside [`Refused`].
pub fn supervise<I: SweepIo>(
    journal: &Journal,
    capabilities: &Capabilities,
    prefs: Prefs,
    backend: &mut impl ResourceBackend,
    sweep_io: impl FnOnce(RestoreGate) -> I,
    origin: Instant,
) -> Result<Authority, Refused> {
    if !prefs.enabled {
        return Err(Refusal::Disabled.into());
    }
    let uid = rustix::process::getuid().as_raw();
    let pid = i32::try_from(std::process::id()).map_err(|_| Refusal::SessionIdentity)?;
    let guard = journal.try_lock().map_err(|_| Refusal::JournalLocked)?;
    let boot_id = read_boot_id(uid)?;
    let mut probed = capabilities.clone();
    probed.systemd_version = Some(probe_systemd_version(backend, origin)?);
    verify_capabilities(&probed)?;
    let session = authenticate_session(uid, pid)?;
    let token = session_token(&boot_id, session, uid);

    let mut io = sweep_io(RestoreGate::open(RestoreProof { _seal: Seal }));
    let session = sweep_clean(journal, &guard, &mut io, boot_id, token, origin)?;

    let gate = MutationGate::open(RecoveryProof { _seal: Seal });
    let restore = RestoreGate::open(RestoreProof { _seal: Seal });
    // Quota failure degrades only quotas: weights remain available under the recovery proof.
    let quota = if prefs.quota_opt_in && quota_capable(&probed) {
        isolated_worker_group(uid, pid)
            .ok()
            .and_then(|proof| QuotaGate::open(proof, true))
    } else {
        None
    };
    Ok(Authority {
        gate,
        restore,
        quota,
        session_token: token,
        _session: session,
    })
}

/// Restore-only supervision for a disabled profile. It reverts leases journaled by an earlier
/// enabled session and mints no mutation, quota or recovery authority, so it never boosts.
///
/// Returns `Ok(None)` without any further checks when the journal holds no records. Otherwise the
/// journal lock, the boot identity and the manager presence are required, the sweep runs through
/// `sweep_io` with the restore-only gate, and the session marker is returned to keep this session
/// guarded for the caller's lifetime.
///
/// # Errors
/// Returns the first condition that is not positively verified, as [`supervise`] does.
pub fn restore_stale<I: SweepIo>(
    journal: &Journal,
    capabilities: &Capabilities,
    sweep_io: impl FnOnce(RestoreGate) -> I,
    origin: Instant,
) -> Result<Option<SessionMarker>, Refused> {
    let uid = rustix::process::getuid().as_raw();
    let pid = i32::try_from(std::process::id()).map_err(|_| Refusal::SessionIdentity)?;
    let guard = journal.try_lock().map_err(|_| Refusal::JournalLocked)?;
    let pending = guard.read().map_err(|_| Refusal::Io)?;
    if pending.records.is_empty() && pending.skipped_record_lines.is_empty() {
        return Ok(None);
    }
    let boot_id = read_boot_id(uid)?;
    if capabilities.manager.is_err() {
        return Err(Refusal::ManagerCapability.into());
    }
    let session = authenticate_session(uid, pid)?;
    let token = session_token(&boot_id, session, uid);

    let mut io = sweep_io(RestoreGate::open(RestoreProof { _seal: Seal }));
    sweep_clean(journal, &guard, &mut io, boot_id, token, origin).map(Some)
}

/// Runs the audited sweep under the journal lock. Returns the session marker only when the sweep
/// failed nowhere, observed nothing ambiguous, saw no boot change and left no record behind.
fn sweep_clean<I: SweepIo>(
    journal: &Journal,
    guard: &LockGuard<'_>,
    io: &mut I,
    boot_id: String,
    token: u64,
    origin: Instant,
) -> Result<SessionMarker, Refused> {
    let mut audited = Audited {
        inner: io,
        boot_id,
        boot_mismatch: false,
        ambiguous: 0,
    };
    let report = run_sweep(guard, &mut audited, elapsed_ms(origin), token);
    // Taken after the sweep: held earlier, this session's own marker would make its leftover
    // leases look live and block their recovery. Held under the journal lock, so no other sweep
    // can probe the marker in between. From here on every refusal returns the marker.
    let session = journal.hold_session(token).map_err(|_| Refusal::Io)?;
    if let Err(reason) = sweep_verdict(&report, audited.ambiguous, audited.boot_mismatch) {
        return Err(Refused::holding(reason, session));
    }
    // Checked independently of the report: any record, from this session or another, blocks.
    let Ok(after) = guard.read() else {
        return Err(Refused::holding(Refusal::Io, session));
    };
    if !after.records.is_empty() {
        return Err(Refused::holding(Refusal::Leftovers, session));
    }
    Ok(session)
}

/// Accepts a sweep only when it failed nowhere, observed nothing ambiguous and saw no boot change.
fn sweep_verdict(
    report: &SweepReport,
    ambiguous: usize,
    boot_mismatch: bool,
) -> Result<(), Refusal> {
    if report.journal_error.is_some()
        || report.conflicts != 0
        || report.restore_failures != 0
        || ambiguous != 0
        || boot_mismatch
    {
        Err(Refusal::Sweep)
    } else {
        Ok(())
    }
}

/// Records the sweep's observations and forwards every call to the real implementation.
struct Audited<'a, I> {
    inner: &'a mut I,
    boot_id: String,
    boot_mismatch: bool,
    ambiguous: usize,
}

impl<I: SweepIo> SweepIo for Audited<'_, I> {
    fn context(&mut self) -> (String, Vec<u64>) {
        let (boot, live) = self.inner.context();
        if boot != self.boot_id {
            self.boot_mismatch = true;
        }
        (self.boot_id.clone(), live)
    }

    fn observe(&mut self, unit: &UnitId, boot_id: &str) -> Observation {
        let observation = self.inner.observe(unit, boot_id);
        if matches!(observation, Observation::Ambiguous) {
            self.ambiguous += 1;
        }
        observation
    }

    fn restore(&mut self, step: &RestoreStep) -> io::Result<bool> {
        self.inner.restore(step)
    }
}

/// Reads a regular, non-symlink file owned by root or this user, bounded in size.
fn read_file(path: &Path, limit: u64, uid: u32) -> Result<String, Refusal> {
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| Refusal::Io)?;
    let file = fs::File::from(fd);
    let meta = file.metadata().map_err(|_| Refusal::Io)?;
    if !meta.file_type().is_file() || (meta.uid() != 0 && meta.uid() != uid) {
        return Err(Refusal::Io);
    }
    let mut text = String::new();
    file.take(limit.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|_| Refusal::Io)?;
    if !u64::try_from(text.len()).is_ok_and(|len| len <= limit) {
        return Err(Refusal::Io);
    }
    Ok(text)
}

/// Reads the kernel boot identity and validates its shape.
fn read_boot_id(uid: u32) -> Result<String, Refusal> {
    let raw = read_file(Path::new(BOOT_ID_PATH), BOOT_ID_MAX_BYTES, uid)
        .map_err(|_| Refusal::BootIdentity)?;
    let boot_id = raw.trim_end_matches('\n');
    let valid = !boot_id.is_empty()
        && boot_id.len() <= BOOT_ID_MAX
        && boot_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if valid {
        Ok(boot_id.to_owned())
    } else {
        Err(Refusal::BootIdentity)
    }
}

/// Milliseconds elapsed on the monotonic clock since `origin`, saturating at the bounds.
fn elapsed_ms(origin: Instant) -> u64 {
    u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Submits a read-only version probe and waits for its completion, refusing on any failure.
///
/// The backend's own deadline fails a silent manager, and `PROBE_TIMEOUT_MS` bounds the wait
/// independently so a backend that never expires operations still cannot stall supervision.
fn probe_systemd_version(
    backend: &mut impl ResourceBackend,
    origin: Instant,
) -> Result<String, Refusal> {
    let ticket = backend
        .submit(Op::Probe { access: ReadAccess })
        .map_err(|_| Refusal::ManagerCapability)?;
    let mut pause = PROBE_PAUSE;
    loop {
        let now_ms = elapsed_ms(origin);
        let completed = backend
            .poll(now_ms)
            .into_iter()
            .find(|completion| completion.ticket == ticket);
        if let Some(completion) = completed {
            return match completion.result {
                Outcome::Capabilities(probed) => probed
                    .systemd_version
                    .filter(|version| !version.is_empty())
                    .ok_or(Refusal::ManagerCapability),
                _ => Err(Refusal::ManagerCapability),
            };
        }
        if now_ms >= PROBE_TIMEOUT_MS {
            return Err(Refusal::ManagerCapability);
        }
        thread::sleep(pause);
        pause = (pause * 2).min(PROBE_PAUSE_MAX);
    }
}

fn verify_capabilities(capabilities: &Capabilities) -> Result<(), Refusal> {
    let verified = capabilities.manager.is_ok()
        && capabilities.cgroup_v2.is_ok()
        && capabilities.delegated_cpu.is_ok()
        && capabilities
            .systemd_version
            .as_deref()
            .is_some_and(|version| !version.is_empty());
    if verified {
        Ok(())
    } else {
        Err(Refusal::ManagerCapability)
    }
}

/// Reports whether the verified manager can apply a CPU quota: a delegated `cpu` controller and a
/// systemd release that exposes `CPUQuotaPerSecUSec`. An unparsable version is not capable.
fn quota_capable(capabilities: &Capabilities) -> bool {
    capabilities.delegated_cpu.is_ok()
        && capabilities
            .systemd_version
            .as_deref()
            .and_then(leading_number)
            .is_some_and(|major| major >= SYSTEMD_QUOTA_MIN_VERSION)
}

/// Parses the leading decimal digits of a systemd version such as `256.5-1ubuntu1`.
fn leading_number(text: &str) -> Option<u64> {
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Returns the single value of `key` in a `KEY=value` file, refusing duplicates.
fn single_field<'a>(text: &'a str, key: &str) -> Result<&'a str, Refusal> {
    let mut values = text
        .lines()
        .filter_map(|line| line.strip_prefix(key)?.strip_prefix('='));
    let value = values.next().ok_or(Refusal::SessionIdentity)?;
    if values.next().is_some() {
        return Err(Refusal::SessionIdentity);
    }
    Ok(value)
}

/// Authenticates the logind session that owns this process and returns its session number.
///
/// Proof is the audit session identifier, the logind session record it names, and the record's
/// active, local, user-class, display-type fields, plus its session leader being this process or
/// one of its ancestors. Environment variables are never consulted.
fn authenticate_session(uid: u32, pid: i32) -> Result<u32, Refusal> {
    let audit =
        read_file(Path::new(AUDIT_SESSION_PATH), 16, uid).map_err(|_| Refusal::SessionIdentity)?;
    let session: u32 = audit.trim().parse().map_err(|_| Refusal::SessionIdentity)?;
    if session == AUDIT_SESSION_UNSET {
        return Err(Refusal::SessionIdentity);
    }
    let path = Path::new(LOGIND_SESSIONS).join(session.to_string());
    let record =
        read_file(&path, SMALL_FILE_MAX_BYTES, uid).map_err(|_| Refusal::SessionIdentity)?;

    let owner: u32 = single_field(&record, "UID")?
        .parse()
        .map_err(|_| Refusal::SessionIdentity)?;
    let local_active = single_field(&record, "ACTIVE")? == "1"
        && single_field(&record, "STATE")? == "active"
        && single_field(&record, "REMOTE")? == "0";
    let interactive = single_field(&record, "CLASS")? == "user"
        && matches!(single_field(&record, "TYPE")?, "wayland" | "x11")
        && !single_field(&record, "SEAT")?.is_empty();
    if owner != uid || !local_active || !interactive {
        return Err(Refusal::SessionIdentity);
    }

    let leader: i32 = single_field(&record, "LEADER")?
        .parse()
        .map_err(|_| Refusal::SessionIdentity)?;
    let identity = read_identity(pid).map_err(|_| Refusal::SessionIdentity)?;
    let owned = leader == identity.pid
        || lineage(&identity)
            .iter()
            .any(|ancestor| ancestor.pid == leader);
    if !owned {
        return Err(Refusal::SessionIdentity);
    }
    Ok(session)
}

/// Derives the session token from boot, logind session and UID.
///
/// The token is stable across restarts within one session, so a restarted worker sweeps its own
/// earlier records. It is not random; see the residual-risk notes in the supervisor report.
fn session_token(boot_id: &str, session: u32, uid: u32) -> u64 {
    boot_id
        .bytes()
        .chain(session.to_le_bytes())
        .chain(uid.to_le_bytes())
        .fold(FNV_OFFSET, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
        })
}

/// Reports whether a cgroup v2 path names a single `FlameWM` worker service unit.
fn is_worker_unit_path(relative: &str) -> bool {
    let path = Path::new(relative);
    if !path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::RootDir | Component::Normal(_)))
    {
        return false;
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.starts_with(WORKER_UNIT_PREFIX) && name.ends_with(UNIT_SUFFIX) && name.len() <= 255
        })
}

/// Proves this process runs alone in its own worker service cgroup.
///
/// Requires exactly one cgroup v2 line naming a `FlameWM` worker service, and a member list that
/// contains only this process. Any helper or foreign member refuses, so no application process
/// can be capped through this proof.
fn isolated_worker_group(uid: u32, pid: i32) -> Result<HotGroupProof, Refusal> {
    let cgroup = read_file(Path::new(SELF_CGROUP_PATH), SMALL_FILE_MAX_BYTES, uid)
        .map_err(|_| Refusal::IsolatedGroup)?;
    let lines: Vec<&str> = cgroup.lines().collect();
    let relative = match lines.as_slice() {
        [only] => only.strip_prefix("0::").ok_or(Refusal::IsolatedGroup)?,
        _ => return Err(Refusal::IsolatedGroup),
    };
    if !is_worker_unit_path(relative) {
        return Err(Refusal::IsolatedGroup);
    }

    let directory = Path::new(CGROUP_ROOT).join(relative.trim_start_matches('/'));
    let meta = fs::symlink_metadata(&directory).map_err(|_| Refusal::IsolatedGroup)?;
    if !meta.is_dir() {
        return Err(Refusal::IsolatedGroup);
    }
    let members = read_file(&directory.join("cgroup.procs"), PROCS_MAX_BYTES, uid)
        .map_err(|_| Refusal::IsolatedGroup)?;
    let only_self = members
        .lines()
        .all(|member| member.trim().parse::<i32>().ok() == Some(pid));
    if !only_self || members.lines().next().is_none() {
        return Err(Refusal::IsolatedGroup);
    }
    Ok(HotGroupProof { _seal: Seal })
}
