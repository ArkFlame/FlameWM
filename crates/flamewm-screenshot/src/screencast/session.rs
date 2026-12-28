//! `ScreenCast` session state machine (S0) and the fail-closed consent and lock gate (S1).
//!
//! Pure logic: no D-Bus, no `PipeWire`, no lock-state source. Every session is bound to the bus
//! unique name that created it (its owner); a session handle is a random 128-bit object path, so
//! a caller cannot name or reach another caller's session. The bus path in `screencast.rs` drives
//! this table; no stream exists until S4.
#![cfg_attr(not(test), allow(dead_code))]

use std::collections::HashMap;
use std::fmt;
use std::time::{Duration, Instant};

/// Most live sessions across all callers. Bounds what a misbehaving caller can pin.
pub const MAX_SESSIONS: usize = 16;

/// How long a session may sit without a call (or, once `Started`, without a delivered frame that
/// `touch` recorded) before it is ended. A live caller that never calls `Start` must not pin its
/// slot forever, and a started stream whose consumer went away must not keep capturing. Streams
/// also end with their owner or with a lock transition.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Most live sessions one caller may hold, whatever its `app_ids`. Stops one caller from taking
/// every global slot by opening sessions under distinct `app_ids`.
pub const MAX_SESSIONS_PER_CALLER: usize = 4;

/// Object path prefix of every session handle this backend mints.
pub const SESSION_PATH_PREFIX: &str = "/org/freedesktop/portal/desktop/session/flamewm/";

/// Why a `ScreenCast` call is refused. Every refusal is portal response 2 with empty results.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The handle names no live session of this caller. Also used for a foreign caller, so a
    /// probe cannot tell another caller's session apart from a missing one.
    UnknownSession,
    /// `create` was asked to reuse a live handle.
    DuplicateSession,
    /// The caller already owns a live session for this `app_id`.
    AppBusy,
    /// The call is not allowed in the session's current phase.
    WrongPhase,
    /// An option value has no meaning in the portal specification.
    InvalidOption(&'static str),
    /// No consent source is wired in, so nothing may be captured.
    NoConsentSource,
    /// The user declined this particular start.
    ConsentDeclined,
    /// The session is locked; nothing is captured while locked.
    Locked,
    /// The caller has no bus identity, so it cannot own a session.
    NoCaller,
    /// The OS random source failed; no unguessable handle can be minted.
    NoEntropy,
    /// `MAX_SESSIONS` live sessions already exist.
    TooManySessions,
    /// The caller already holds `MAX_SESSIONS_PER_CALLER` live sessions.
    TooManySessionsForCaller,
    /// No stream owner could open a stream for the started session.
    StreamUnavailable,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownSession => f.write_str("unknown session"),
            Self::DuplicateSession => f.write_str("session handle already exists"),
            Self::AppBusy => f.write_str("app already has a session"),
            Self::WrongPhase => f.write_str("call not allowed in this session phase"),
            Self::InvalidOption(name) => write!(f, "invalid option {name}"),
            Self::NoConsentSource => f.write_str("no consent source"),
            Self::ConsentDeclined => f.write_str("capture declined"),
            Self::Locked => f.write_str("session is locked"),
            Self::NoCaller => f.write_str("caller has no bus identity"),
            Self::NoEntropy => f.write_str("no OS randomness for session handle"),
            Self::TooManySessions => f.write_str("too many live sessions"),
            Self::TooManySessionsForCaller => f.write_str("caller has too many live sessions"),
            Self::StreamUnavailable => f.write_str("no stream owner"),
        }
    }
}

/// `SelectSources` `types` bits (a bitmask).
pub const SOURCE_MONITOR: u32 = 1;
pub const SOURCE_WINDOW: u32 = 2;
pub const SOURCE_VIRTUAL: u32 = 4;
/// `SelectSources` `cursor_mode` bit values (exactly one).
const CURSOR_HIDDEN: u32 = 1;
const CURSOR_EMBEDDED: u32 = 2;
const CURSOR_METADATA: u32 = 4;

/// A non-empty set of the known source types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceTypes(u32);

impl SourceTypes {
    pub fn parse(bits: u32) -> Result<Self, Refusal> {
        let known = SOURCE_MONITOR | SOURCE_WINDOW | SOURCE_VIRTUAL;
        if bits == 0 || bits & !known != 0 {
            return Err(Refusal::InvalidOption("types"));
        }
        Ok(Self(bits))
    }

    pub fn bits(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorMode {
    Hidden,
    Embedded,
    Metadata,
}

impl CursorMode {
    pub fn parse(value: u32) -> Result<Self, Refusal> {
        match value {
            CURSOR_HIDDEN => Ok(Self::Hidden),
            CURSOR_EMBEDDED => Ok(Self::Embedded),
            CURSOR_METADATA => Ok(Self::Metadata),
            _ => Err(Refusal::InvalidOption("cursor_mode")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersistMode {
    None,
    Application,
    ExplicitlyRevoked,
}

impl PersistMode {
    pub fn parse(value: u32) -> Result<Self, Refusal> {
        match value {
            0 => Ok(Self::None),
            1 => Ok(Self::Application),
            2 => Ok(Self::ExplicitlyRevoked),
            _ => Err(Refusal::InvalidOption("persist_mode")),
        }
    }
}

/// Parsed `SelectSources` options. Absent keys take the portal defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectOpts {
    pub sources: SourceTypes,
    pub cursor: CursorMode,
    pub persist: PersistMode,
    /// Output (monitor) id the caller named, if any. Stored for the stream owner; it never widens
    /// what consent covers.
    pub output: Option<u32>,
    /// The caller sent a `restore_token`. Presence only: persisted consent is never honoured, so
    /// this flag never skips the consent gate.
    pub restore_token_offered: bool,
}

impl SelectOpts {
    pub fn parse(
        types: Option<u32>,
        cursor: Option<u32>,
        persist: Option<u32>,
    ) -> Result<Self, Refusal> {
        Ok(Self {
            sources: SourceTypes::parse(types.unwrap_or(SOURCE_MONITOR))?,
            cursor: CursorMode::parse(cursor.unwrap_or(CURSOR_HIDDEN))?,
            persist: PersistMode::parse(persist.unwrap_or(0))?,
            output: None,
            restore_token_offered: false,
        })
    }

    pub fn with_output(self, output: Option<u32>) -> Self {
        Self { output, ..self }
    }

    pub fn with_restore_token_offered(self, offered: bool) -> Self {
        Self {
            restore_token_offered: offered,
            ..self
        }
    }
}

/// Where one session is in its lifetime. A closed session is removed from the table, so there
/// is no `Closed` phase to observe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Created,
    Selected(SelectOpts),
    Started,
}

struct Entry {
    owner: String,
    app_id: String,
    phase: Phase,
    /// Last call that moved this session (create, select or start).
    touched: Instant,
}

/// What a start asks the gate to approve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureRequest {
    pub app_id: String,
    pub sources: SourceTypes,
    pub cursor_embedded: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateDecision {
    Allow,
    Deny(Refusal),
}

/// Decides every start. Consulted once per `Start`, never cached.
pub trait CaptureGate {
    fn allow(&self, req: &CaptureRequest) -> GateDecision;
}

/// Default gate: no consent source exists, so every start is denied.
pub struct FailClosed;

impl CaptureGate for FailClosed {
    fn allow(&self, _req: &CaptureRequest) -> GateDecision {
        GateDecision::Deny(Refusal::NoConsentSource)
    }
}

/// Whether the session is locked. The session owner provides it; until one does, `FailClosed`
/// is the only gate in use.
pub trait LockState {
    fn locked(&self) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consent {
    Granted,
    Declined,
}

/// The user's answer for one start. Asked again on every start.
pub trait ConsentSource {
    fn decide(&self, req: &CaptureRequest) -> Consent;
}

/// Allows a start only when the session is unlocked and this start was consented to. A locked
/// session refuses before the consent source is asked.
pub struct ConsentGate<'a> {
    pub lock: &'a dyn LockState,
    pub consent: &'a dyn ConsentSource,
}

impl CaptureGate for ConsentGate<'_> {
    fn allow(&self, req: &CaptureRequest) -> GateDecision {
        if self.lock.locked() {
            return GateDecision::Deny(Refusal::Locked);
        }
        match self.consent.decide(req) {
            Consent::Granted => GateDecision::Allow,
            Consent::Declined => GateDecision::Deny(Refusal::ConsentDeclined),
        }
    }
}

/// Live `ScreenCast` sessions keyed by their random handle. Every lookup takes the caller's bus
/// name; a session answers only to the owner that created it.
#[derive(Default)]
pub struct SessionTable {
    sessions: HashMap<String, Entry>,
}

impl SessionTable {
    /// Opens a session for `owner` with a fresh random handle.
    pub fn create(&mut self, owner: &str, app_id: &str) -> Result<String, Refusal> {
        self.create_with_token(owner, app_id, random_token()?)
    }

    /// Opens a session whose handle is derived from `token`. `create` uses OS randomness; this
    /// form exists so tests can name the handle.
    pub fn create_with_token(
        &mut self,
        owner: &str,
        app_id: &str,
        token: [u8; 16],
    ) -> Result<String, Refusal> {
        if owner.is_empty() {
            return Err(Refusal::NoCaller);
        }
        if self.sessions.len() >= MAX_SESSIONS {
            return Err(Refusal::TooManySessions);
        }
        let held = self
            .sessions
            .values()
            .filter(|entry| entry.owner == owner)
            .count();
        if held >= MAX_SESSIONS_PER_CALLER {
            return Err(Refusal::TooManySessionsForCaller);
        }
        // One session per (caller, app_id). An empty app_id is still scoped to its caller, so two
        // callers that both omit app_id never share a slot.
        if self
            .sessions
            .values()
            .any(|entry| entry.owner == owner && entry.app_id == app_id)
        {
            return Err(Refusal::AppBusy);
        }
        let handle = session_path(&token);
        if self.sessions.contains_key(&handle) {
            return Err(Refusal::DuplicateSession);
        }
        self.sessions.insert(
            handle.clone(),
            Entry {
                owner: owner.to_owned(),
                app_id: app_id.to_owned(),
                phase: Phase::Created,
                touched: Instant::now(),
            },
        );
        Ok(handle)
    }

    /// Records the options. Only valid before the session has been selected or started.
    pub fn select(&mut self, handle: &str, owner: &str, opts: SelectOpts) -> Result<(), Refusal> {
        let entry = self.entry_mut(handle, owner)?;
        if entry.phase != Phase::Created {
            return Err(Refusal::WrongPhase);
        }
        entry.phase = Phase::Selected(opts);
        entry.touched = Instant::now();
        Ok(())
    }

    /// Asks the gate for one start. A denial leaves the session `Selected`, so the frontend can
    /// ask again; only an `Allow` moves it to `Started`.
    pub fn start(
        &mut self,
        handle: &str,
        owner: &str,
        gate: &dyn CaptureGate,
    ) -> Result<SelectOpts, Refusal> {
        let entry = self.entry_mut(handle, owner)?;
        entry.touched = Instant::now();
        let Phase::Selected(opts) = entry.phase else {
            return Err(Refusal::WrongPhase);
        };
        let req = CaptureRequest {
            app_id: entry.app_id.clone(),
            sources: opts.sources,
            cursor_embedded: opts.cursor == CursorMode::Embedded,
        };
        match gate.allow(&req) {
            GateDecision::Allow => {
                entry.phase = Phase::Started;
                Ok(opts)
            }
            GateDecision::Deny(refusal) => Err(refusal),
        }
    }

    /// Ends one session of `owner`. Returns false when the handle was not live for that owner.
    pub fn close(&mut self, handle: &str, owner: &str) -> bool {
        if self.sessions.get(handle).is_some_and(|e| e.owner == owner) {
            self.sessions.remove(handle);
            true
        } else {
            false
        }
    }

    /// Ends every session of one caller, for when its bus name disappears. Returns how many ended.
    pub fn close_owner(&mut self, owner: &str) -> usize {
        let before = self.sessions.len();
        self.sessions.retain(|_, entry| entry.owner != owner);
        before - self.sessions.len()
    }

    /// Ends every session idle for `idle` or longer, `Started` ones included. A started session
    /// stays alive while its stream owner calls `touch` on delivered frames, or while
    /// `touch_started_where` keeps it for a connected consumer. Returns how many
    /// ended. `now` is a parameter so tests need no sleep.
    pub fn expire_idle(&mut self, now: Instant, idle: Duration) -> usize {
        let before = self.sessions.len();
        self.sessions
            .retain(|_, entry| now.saturating_duration_since(entry.touched) < idle);
        before - self.sessions.len()
    }

    /// The instant `expire_idle(_, idle)` first ends a session: the oldest `touched` plus `idle`.
    /// `None` when no session is live. Pure: it reads no clock.
    pub fn earliest_expiry(&self, idle: Duration) -> Option<Instant> {
        self.sessions
            .values()
            .map(|entry| entry.touched)
            .min()
            .and_then(|oldest| oldest.checked_add(idle))
    }

    /// Records activity on a `Started` session (a delivered frame), resetting its idle clock.
    pub fn touch(&mut self, handle: &str, owner: &str) -> Result<(), Refusal> {
        let entry = self.entry_mut(handle, owner)?;
        if entry.phase != Phase::Started {
            return Err(Refusal::WrongPhase);
        }
        entry.touched = Instant::now();
        Ok(())
    }

    /// Resets the idle clock of every `Started` session whose handle `keep` accepts, at `now`.
    /// The sweep passes the streams with a connected consumer, so a static screen that delivers
    /// no frames does not expire a stream someone is still reading.
    pub fn touch_started_where(&mut self, now: Instant, mut keep: impl FnMut(&str) -> bool) {
        for (handle, entry) in &mut self.sessions {
            if entry.phase == Phase::Started && keep(handle.as_str()) {
                entry.touched = now;
            }
        }
    }

    /// Handles of every `Started` session, whatever its owner. The stream owner tears down any
    /// stream whose handle is not in this list.
    pub fn live_started(&self) -> Vec<String> {
        self.sessions
            .iter()
            .filter(|(_, entry)| entry.phase == Phase::Started)
            .map(|(handle, _)| handle.clone())
            .collect()
    }

    /// Ends every session, for a lock transition. Returns how many ended.
    pub fn close_all(&mut self) -> usize {
        let count = self.sessions.len();
        self.sessions.clear();
        count
    }

    /// Frame delivery check: the session must belong to `owner`, be `Started`, and the screen
    /// must not be locked. Checked by the frame sink before every frame is pulled.
    pub fn delivery_allowed(
        &self,
        handle: &str,
        owner: &str,
        lock: &dyn LockState,
    ) -> Result<(), Refusal> {
        let entry = self.entry(handle, owner)?;
        if entry.phase != Phase::Started {
            return Err(Refusal::WrongPhase);
        }
        if lock.locked() {
            return Err(Refusal::Locked);
        }
        Ok(())
    }

    pub fn phase(&self, handle: &str, owner: &str) -> Option<Phase> {
        self.entry(handle, owner).ok().map(|entry| entry.phase)
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    fn entry(&self, handle: &str, owner: &str) -> Result<&Entry, Refusal> {
        self.sessions
            .get(handle)
            .filter(|entry| entry.owner == owner)
            .ok_or(Refusal::UnknownSession)
    }

    fn entry_mut(&mut self, handle: &str, owner: &str) -> Result<&mut Entry, Refusal> {
        match self.sessions.get_mut(handle) {
            Some(entry) if entry.owner == owner => Ok(entry),
            _ => Err(Refusal::UnknownSession),
        }
    }
}

/// 128 bits from the OS random source. Fails closed: no fallback to a weaker source.
fn random_token() -> Result<[u8; 16], Refusal> {
    use std::io::Read;
    let mut token = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut token))
        .map_err(|_| Refusal::NoEntropy)?;
    Ok(token)
}

/// `SESSION_PATH_PREFIX` followed by the 32 lowercase hex digits of `token`.
fn session_path(token: &[u8; 16]) -> String {
    use std::fmt::Write as _;
    let mut path = String::from(SESSION_PATH_PREFIX);
    for byte in token {
        let _ = write!(path, "{byte:02x}");
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const OWNER: &str = ":1.10";
    const OTHER_OWNER: &str = ":1.11";
    const APP: &str = "org.example.App";
    const TOKEN: [u8; 16] = [0x11; 16];

    fn monitor_opts() -> SelectOpts {
        SelectOpts::parse(None, None, None).unwrap()
    }

    struct Unlocked;
    impl LockState for Unlocked {
        fn locked(&self) -> bool {
            false
        }
    }

    struct Locked;
    impl LockState for Locked {
        fn locked(&self) -> bool {
            true
        }
    }

    /// Answers with a fixed decision and counts how often it was asked.
    struct Answer {
        decision: Consent,
        asked: Cell<u32>,
    }

    impl Answer {
        fn new(decision: Consent) -> Self {
            Self {
                decision,
                asked: Cell::new(0),
            }
        }
    }

    impl ConsentSource for Answer {
        fn decide(&self, _req: &CaptureRequest) -> Consent {
            self.asked.set(self.asked.get() + 1);
            self.decision
        }
    }

    /// A consent source that always grants.
    fn granting() -> Answer {
        Answer::new(Consent::Granted)
    }

    fn created(table: &mut SessionTable, owner: &str, token: [u8; 16]) -> String {
        table.create_with_token(owner, APP, token).unwrap()
    }

    fn selected(table: &mut SessionTable) -> String {
        let handle = created(table, OWNER, TOKEN);
        table.select(&handle, OWNER, monitor_opts()).unwrap();
        handle
    }

    #[test]
    fn phases_run_in_order_create_select_start() {
        let mut table = SessionTable::default();
        let handle = created(&mut table, OWNER, TOKEN);
        assert_eq!(table.phase(&handle, OWNER), Some(Phase::Created));
        table.select(&handle, OWNER, monitor_opts()).unwrap();
        assert_eq!(
            table.phase(&handle, OWNER),
            Some(Phase::Selected(monitor_opts()))
        );
        let gate = ConsentGate {
            lock: &Unlocked,
            consent: &granting(),
        };
        assert_eq!(table.start(&handle, OWNER, &gate), Ok(monitor_opts()));
        assert_eq!(table.phase(&handle, OWNER), Some(Phase::Started));
    }

    #[test]
    fn select_before_create_is_unknown_session() {
        let mut table = SessionTable::default();
        assert_eq!(
            table.select("/never/created", OWNER, monitor_opts()),
            Err(Refusal::UnknownSession)
        );
    }

    #[test]
    fn start_before_select_is_wrong_phase() {
        let mut table = SessionTable::default();
        let handle = created(&mut table, OWNER, TOKEN);
        assert_eq!(
            table.start(&handle, OWNER, &FailClosed),
            Err(Refusal::WrongPhase)
        );
    }

    #[test]
    fn second_select_and_second_start_are_wrong_phase() {
        let mut table = SessionTable::default();
        let handle = selected(&mut table);
        assert_eq!(
            table.select(&handle, OWNER, monitor_opts()),
            Err(Refusal::WrongPhase)
        );
        let gate = ConsentGate {
            lock: &Unlocked,
            consent: &granting(),
        };
        table.start(&handle, OWNER, &gate).unwrap();
        assert_eq!(table.start(&handle, OWNER, &gate), Err(Refusal::WrongPhase));
    }

    #[test]
    fn duplicate_handle_is_refused() {
        let mut table = SessionTable::default();
        created(&mut table, OWNER, TOKEN);
        assert_eq!(
            table.create_with_token(OWNER, "org.example.Other", TOKEN),
            Err(Refusal::DuplicateSession)
        );
    }

    #[test]
    fn one_live_session_per_app_per_caller() {
        let mut table = SessionTable::default();
        created(&mut table, OWNER, TOKEN);
        assert_eq!(
            table.create_with_token(OWNER, APP, [0x22; 16]),
            Err(Refusal::AppBusy)
        );
        table
            .create_with_token(OTHER_OWNER, APP, [0x22; 16])
            .unwrap();
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn empty_app_id_is_not_shared_across_callers() {
        let mut table = SessionTable::default();
        table.create_with_token(OWNER, "", [0x31; 16]).unwrap();
        table
            .create_with_token(OTHER_OWNER, "", [0x32; 16])
            .unwrap();
        assert_eq!(
            table.create_with_token(OWNER, "", [0x33; 16]),
            Err(Refusal::AppBusy)
        );
    }

    #[test]
    fn caller_without_identity_cannot_own_a_session() {
        let mut table = SessionTable::default();
        assert_eq!(
            table.create_with_token("", APP, TOKEN),
            Err(Refusal::NoCaller)
        );
        assert_eq!(table.len(), 0);
    }

    #[test]
    fn idle_sessions_expire_including_started_ones() {
        let mut table = SessionTable::default();
        let idle = created(&mut table, OWNER, TOKEN);
        let started = created(&mut table, OTHER_OWNER, [0x44; 16]);
        table.select(&started, OTHER_OWNER, monitor_opts()).unwrap();
        let gate = ConsentGate {
            lock: &Unlocked,
            consent: &granting(),
        };
        table.start(&started, OTHER_OWNER, &gate).unwrap();
        let later = Instant::now() + IDLE_TIMEOUT * 2;
        assert_eq!(table.expire_idle(later, IDLE_TIMEOUT), 2);
        assert_eq!(table.phase(&idle, OWNER), None);
        assert_eq!(table.phase(&started, OTHER_OWNER), None);
        assert_eq!(table.live_started().len(), 0);
    }

    #[test]
    fn earliest_expiry_is_the_oldest_touch_plus_the_idle_timeout() {
        let mut table = SessionTable::default();
        assert_eq!(table.earliest_expiry(IDLE_TIMEOUT), None);
        let newer = created(&mut table, OWNER, TOKEN);
        let older = created(&mut table, OTHER_OWNER, [0x46; 16]);
        let base = Instant::now();
        table.sessions.get_mut(&newer).unwrap().touched = base + Duration::from_secs(60);
        table.sessions.get_mut(&older).unwrap().touched = base;
        assert_eq!(
            table.earliest_expiry(IDLE_TIMEOUT),
            Some(base + IDLE_TIMEOUT)
        );
        // At that instant only the oldest session ends; the newer one is due later.
        assert_eq!(table.expire_idle(base + IDLE_TIMEOUT, IDLE_TIMEOUT), 1);
        assert_eq!(table.phase(&older, OTHER_OWNER), None);
        assert_eq!(table.phase(&newer, OWNER), Some(Phase::Created));
        assert_eq!(
            table.earliest_expiry(IDLE_TIMEOUT),
            Some(base + Duration::from_secs(60) + IDLE_TIMEOUT)
        );
        table.close_all();
        assert_eq!(table.earliest_expiry(IDLE_TIMEOUT), None);
    }

    #[test]
    fn touched_started_session_survives_the_sweep() {
        let mut table = SessionTable::default();
        let started = created(&mut table, OWNER, TOKEN);
        table.select(&started, OWNER, monitor_opts()).unwrap();
        let gate = ConsentGate {
            lock: &Unlocked,
            consent: &granting(),
        };
        table.start(&started, OWNER, &gate).unwrap();
        table.touch(&started, OWNER).unwrap();
        assert_eq!(table.expire_idle(Instant::now(), IDLE_TIMEOUT), 0);
        assert_eq!(table.live_started(), vec![started.clone()]);
        // Touch is refused for a foreign caller and for a session that is not started.
        assert_eq!(
            table.touch(&started, OTHER_OWNER),
            Err(Refusal::UnknownSession)
        );
        let unstarted = created(&mut table, OTHER_OWNER, [0x45; 16]);
        assert_eq!(
            table.touch(&unstarted, OTHER_OWNER),
            Err(Refusal::WrongPhase)
        );
    }

    #[test]
    fn fresh_sessions_survive_the_expiry_sweep() {
        let mut table = SessionTable::default();
        created(&mut table, OWNER, TOKEN);
        assert_eq!(table.expire_idle(Instant::now(), IDLE_TIMEOUT), 0);
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn close_frees_the_app_slot() {
        let mut table = SessionTable::default();
        let handle = created(&mut table, OWNER, TOKEN);
        assert!(table.close(&handle, OWNER));
        assert!(!table.close(&handle, OWNER));
        created(&mut table, OWNER, [0x44; 16]);
    }

    #[test]
    fn closed_session_cannot_be_selected_or_started() {
        let mut table = SessionTable::default();
        let handle = selected(&mut table);
        table.close(&handle, OWNER);
        assert_eq!(
            table.select(&handle, OWNER, monitor_opts()),
            Err(Refusal::UnknownSession)
        );
        assert_eq!(
            table.start(&handle, OWNER, &FailClosed),
            Err(Refusal::UnknownSession)
        );
    }

    #[test]
    fn foreign_caller_cannot_select_start_or_close() {
        let mut table = SessionTable::default();
        let handle = created(&mut table, OWNER, TOKEN);
        assert_eq!(
            table.select(&handle, OTHER_OWNER, monitor_opts()),
            Err(Refusal::UnknownSession)
        );
        assert_eq!(
            table.start(&handle, OTHER_OWNER, &FailClosed),
            Err(Refusal::UnknownSession)
        );
        assert!(!table.close(&handle, OTHER_OWNER));
        assert_eq!(table.phase(&handle, OTHER_OWNER), None);
        assert_eq!(table.phase(&handle, OWNER), Some(Phase::Created));
    }

    #[test]
    fn close_owner_drops_only_that_callers_sessions() {
        let mut table = SessionTable::default();
        let mine = created(&mut table, OWNER, TOKEN);
        let theirs = created(&mut table, OTHER_OWNER, [0x55; 16]);
        assert_eq!(table.close_owner(OWNER), 1);
        assert_eq!(table.phase(&mine, OWNER), None);
        assert_eq!(table.phase(&theirs, OTHER_OWNER), Some(Phase::Created));
        assert_eq!(table.close_owner(OWNER), 0);
    }

    #[test]
    fn lock_transition_closes_every_session() {
        let mut table = SessionTable::default();
        created(&mut table, OWNER, TOKEN);
        created(&mut table, OTHER_OWNER, [0x55; 16]);
        assert_eq!(table.close_all(), 2);
        assert_eq!(table.len(), 0);
    }

    #[test]
    fn session_cap_refuses_the_next_session() {
        let mut table = SessionTable::default();
        for i in 0..MAX_SESSIONS {
            let owner = format!(":1.{i}");
            table.create_with_token(&owner, APP, [i as u8; 16]).unwrap();
        }
        assert_eq!(
            table.create_with_token(":1.999", APP, [0xee; 16]),
            Err(Refusal::TooManySessions)
        );
    }

    #[test]
    fn one_caller_cannot_exhaust_the_global_cap_with_distinct_app_ids() {
        let mut table = SessionTable::default();
        for i in 0..MAX_SESSIONS_PER_CALLER {
            let app = format!("org.example.App{i}");
            table.create_with_token(OWNER, &app, [i as u8; 16]).unwrap();
        }
        assert_eq!(
            table.create_with_token(OWNER, "org.example.Extra", [0x40; 16]),
            Err(Refusal::TooManySessionsForCaller)
        );
        // Other callers still get slots while the greedy caller is capped.
        assert!(
            table
                .create_with_token(OTHER_OWNER, APP, [0x41; 16])
                .is_ok()
        );
        // Closing one frees one slot for the same caller.
        let first = session_path(&[0u8; 16]);
        assert!(table.close(&first, OWNER));
        assert!(
            table
                .create_with_token(OWNER, "org.example.Extra", [0x42; 16])
                .is_ok()
        );
    }

    #[test]
    fn handles_are_random_and_well_formed() {
        let mut table = SessionTable::default();
        let a = table.create(OWNER, "one").unwrap();
        let b = table.create(OWNER, "two").unwrap();
        assert_ne!(a, b);
        for handle in [&a, &b] {
            let tail = handle.strip_prefix(SESSION_PATH_PREFIX).unwrap();
            assert_eq!(tail.len(), 32);
            assert!(tail.bytes().all(|c| c.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn handle_is_the_token_in_hex() {
        let mut table = SessionTable::default();
        let handle = created(&mut table, OWNER, [0xab; 16]);
        assert_eq!(handle, format!("{SESSION_PATH_PREFIX}{}", "ab".repeat(16)));
    }

    #[test]
    fn delivery_requires_started_unlocked_and_owner() {
        let mut table = SessionTable::default();
        let handle = selected(&mut table);
        assert_eq!(
            table.delivery_allowed(&handle, OWNER, &Unlocked),
            Err(Refusal::WrongPhase)
        );
        let gate = ConsentGate {
            lock: &Unlocked,
            consent: &granting(),
        };
        table.start(&handle, OWNER, &gate).unwrap();
        assert_eq!(table.delivery_allowed(&handle, OWNER, &Unlocked), Ok(()));
        assert_eq!(
            table.delivery_allowed(&handle, OWNER, &Locked),
            Err(Refusal::Locked)
        );
        assert_eq!(
            table.delivery_allowed(&handle, OTHER_OWNER, &Unlocked),
            Err(Refusal::UnknownSession)
        );
        table.close(&handle, OWNER);
        assert_eq!(
            table.delivery_allowed(&handle, OWNER, &Unlocked),
            Err(Refusal::UnknownSession)
        );
    }

    #[test]
    fn option_bits_outside_the_spec_are_rejected() {
        assert_eq!(
            SelectOpts::parse(Some(0), None, None),
            Err(Refusal::InvalidOption("types"))
        );
        assert_eq!(
            SelectOpts::parse(Some(8), None, None),
            Err(Refusal::InvalidOption("types"))
        );
        assert_eq!(
            SelectOpts::parse(Some(3), None, None)
                .unwrap()
                .sources
                .bits(),
            3
        );
        assert_eq!(
            SelectOpts::parse(None, Some(0), None),
            Err(Refusal::InvalidOption("cursor_mode"))
        );
        assert_eq!(
            SelectOpts::parse(None, Some(3), None),
            Err(Refusal::InvalidOption("cursor_mode"))
        );
        assert_eq!(
            SelectOpts::parse(None, None, Some(3)),
            Err(Refusal::InvalidOption("persist_mode"))
        );
    }

    #[test]
    fn absent_options_take_portal_defaults() {
        let opts = SelectOpts::parse(None, None, None).unwrap();
        assert_eq!(opts.sources.bits(), SOURCE_MONITOR);
        assert_eq!(opts.cursor, CursorMode::Hidden);
        assert_eq!(opts.persist, PersistMode::None);
    }

    #[test]
    fn cursor_and_persist_values_map_to_modes() {
        assert_eq!(CursorMode::parse(2), Ok(CursorMode::Embedded));
        assert_eq!(CursorMode::parse(4), Ok(CursorMode::Metadata));
        assert_eq!(PersistMode::parse(1), Ok(PersistMode::Application));
        assert_eq!(PersistMode::parse(2), Ok(PersistMode::ExplicitlyRevoked));
    }

    #[test]
    fn fail_closed_denies_every_start_and_keeps_session_selected() {
        let mut table = SessionTable::default();
        let handle = selected(&mut table);
        assert_eq!(
            table.start(&handle, OWNER, &FailClosed),
            Err(Refusal::NoConsentSource)
        );
        assert_eq!(
            table.phase(&handle, OWNER),
            Some(Phase::Selected(monitor_opts()))
        );
    }

    #[test]
    fn locked_session_is_refused_without_asking_for_consent() {
        let consent = granting();
        let gate = ConsentGate {
            lock: &Locked,
            consent: &consent,
        };
        let mut table = SessionTable::default();
        let handle = selected(&mut table);
        assert_eq!(table.start(&handle, OWNER, &gate), Err(Refusal::Locked));
        assert_eq!(consent.asked.get(), 0);
    }

    #[test]
    fn declined_start_is_refused_and_can_be_retried() {
        let mut table = SessionTable::default();
        let handle = selected(&mut table);
        let declined = Answer::new(Consent::Declined);
        let no = ConsentGate {
            lock: &Unlocked,
            consent: &declined,
        };
        assert_eq!(
            table.start(&handle, OWNER, &no),
            Err(Refusal::ConsentDeclined)
        );
        let yes = granting();
        let gate = ConsentGate {
            lock: &Unlocked,
            consent: &yes,
        };
        assert!(table.start(&handle, OWNER, &gate).is_ok());
    }

    #[test]
    fn consent_is_asked_on_every_start_not_remembered() {
        let consent = granting();
        let gate = ConsentGate {
            lock: &Unlocked,
            consent: &consent,
        };
        let mut table = SessionTable::default();
        let first = selected(&mut table);
        table.start(&first, OWNER, &gate).unwrap();
        table.close(&first, OWNER);
        let second = created(&mut table, OWNER, [0x66; 16]);
        table.select(&second, OWNER, monitor_opts()).unwrap();
        table.start(&second, OWNER, &gate).unwrap();
        assert_eq!(consent.asked.get(), 2);
    }

    #[test]
    fn gate_sees_app_sources_and_cursor_embedding() {
        struct Capture;
        impl CaptureGate for Capture {
            fn allow(&self, req: &CaptureRequest) -> GateDecision {
                assert_eq!(req.app_id, APP);
                assert_eq!(req.sources.bits(), SOURCE_WINDOW);
                assert!(req.cursor_embedded);
                GateDecision::Allow
            }
        }
        let mut table = SessionTable::default();
        let handle = created(&mut table, OWNER, TOKEN);
        let opts = SelectOpts::parse(Some(SOURCE_WINDOW), Some(2), None).unwrap();
        table.select(&handle, OWNER, opts).unwrap();
        assert_eq!(table.start(&handle, OWNER, &Capture), Ok(opts));
    }

    #[test]
    fn metadata_cursor_is_not_embedded() {
        struct NotEmbedded;
        impl CaptureGate for NotEmbedded {
            fn allow(&self, req: &CaptureRequest) -> GateDecision {
                assert!(!req.cursor_embedded);
                GateDecision::Allow
            }
        }
        let mut table = SessionTable::default();
        let handle = created(&mut table, OWNER, TOKEN);
        table
            .select(
                &handle,
                OWNER,
                SelectOpts::parse(None, Some(4), None).unwrap(),
            )
            .unwrap();
        assert!(table.start(&handle, OWNER, &NotEmbedded).is_ok());
    }
}
