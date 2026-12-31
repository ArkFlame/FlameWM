//! PAM authentication loaded with `dlopen`, so no build-time libpam dependency
//! exists. Every failure path resolves to a non-unlocked outcome.
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use crate::secret::{wipe, wipe_bytes};

pub const SERVICE: &str = "flamewm-lock";
const LIBRARY_NAMES: [&str; 2] = ["libpam.so.0", "libpam.so"];
const RTLD_NOW: c_int = 2;

const PAM_SUCCESS: c_int = 0;
const PAM_SYSTEM_ERR: c_int = 4;
const PAM_BUF_ERR: c_int = 5;
const PAM_AUTH_ERR: c_int = 7;
const PAM_USER_UNKNOWN: c_int = 10;
/// Account-stage code: the password was right but must be changed before login.
const PAM_NEW_AUTHTOK_REQD: c_int = 12;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
const PAM_MAX_NUM_MSG: c_int = 32;

#[repr(C)]
pub struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
pub struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

type ConvFn = unsafe extern "C" fn(
    c_int,
    *mut *const PamMessage,
    *mut *mut PamResponse,
    *mut c_void,
) -> c_int;

#[repr(C)]
pub struct PamConv {
    conv: Option<ConvFn>,
    appdata_ptr: *mut c_void,
}

type PamStartFn =
    unsafe extern "C" fn(*const c_char, *const c_char, *const PamConv, *mut *mut c_void) -> c_int;
type PamCallFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Unlocked,
    /// Wrong credentials or an account that may not log in: stay locked, say "failed".
    Denied,
    /// The password was accepted but must be changed at a console: stay locked, say so, and do not
    /// count it as a wrong guess.
    PasswordExpired,
    /// Any other failure, including a missing libpam: stay locked, say "unavailable".
    Unavailable,
}

/// Most PAM workers one lock loop runs at once. A worker that a PAM module has stalled keeps its
/// slot after the attempt is cancelled, so the thread count stays bounded however often Enter is
/// pressed.
pub const MAX_LIVE_WORKERS: usize = 2;

/// Counts the PAM workers still running for one lock loop.
pub struct WorkerSlots {
    live: Mutex<usize>,
    freed: Condvar,
    max: usize,
}

impl WorkerSlots {
    #[must_use]
    pub fn new(max: usize) -> Arc<Self> {
        Arc::new(Self {
            live: Mutex::new(0),
            freed: Condvar::new(),
            max,
        })
    }

    fn live(&self) -> MutexGuard<'_, usize> {
        // The count is plain data, so it stays valid if a holder panicked: read it anyway.
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Blocks until a slot is free or `timeout` passes. Returns `true` when a slot is free.
    #[cfg(test)]
    pub fn wait_for_free(&self, timeout: std::time::Duration) -> bool {
        let (live, _) = self
            .freed
            .wait_timeout_while(self.live(), timeout, |live| *live >= self.max)
            .unwrap_or_else(PoisonError::into_inner);
        *live < self.max
    }
}

/// One claimed worker slot. It moves into the worker thread and gives the slot back on drop, so a
/// worker that fails to start or unwinds frees its slot too.
pub struct WorkerSlot {
    pool: Arc<WorkerSlots>,
}

impl WorkerSlot {
    /// Claims a slot, or `None` when every slot of `pool` is taken.
    #[must_use]
    pub fn claim(pool: &Arc<WorkerSlots>) -> Option<Self> {
        let mut live = pool.live();
        if *live >= pool.max {
            return None;
        }
        *live += 1;
        Some(Self {
            pool: Arc::clone(pool),
        })
    }
}

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        {
            let mut live = self.pool.live();
            *live = live.saturating_sub(1);
        }
        self.pool.freed.notify_one();
    }
}

/// Answers PAM prompts. `ECHO_OFF` gets the password, `ECHO_ON` the username,
/// informational messages get no reply, and unknown styles are rejected.
pub fn build_replies(
    styles: &[c_int],
    password: &str,
    username: &str,
) -> Result<Vec<Option<String>>, c_int> {
    let mut replies: Vec<Option<String>> = Vec::with_capacity(styles.len());
    for &style in styles {
        match style {
            PAM_PROMPT_ECHO_OFF => replies.push(Some(password.to_string())),
            PAM_PROMPT_ECHO_ON => replies.push(Some(username.to_string())),
            PAM_ERROR_MSG | PAM_TEXT_INFO => replies.push(None),
            _ => {
                // A half-built vector would otherwise free its password copies unwiped.
                for reply in replies.iter_mut().flatten() {
                    crate::secret::wipe(reply);
                }
                return Err(PAM_CONV_ERR);
            }
        }
    }
    Ok(replies)
}

/// Operations a PAM transaction needs; the real libpam and test doubles both implement it.
pub trait PamSession {
    fn start(&mut self) -> Result<(), c_int>;
    fn authenticate(&mut self) -> c_int;
    fn acct_mgmt(&mut self) -> c_int;
    fn end(&mut self, status: c_int);
}

/// Pure decision for a PAM backend failure: authentication is the only lost capability, the lock
/// surface keeps covering the screen, and the session, shell and other windows keep working.
#[must_use]
pub fn pam_failure_blast_radius() -> flamewm_session_core::diagnostics::BlastRadius {
    flamewm_session_core::diagnostics::BlastRadius::new(
        ["session", "shell", "wm", "lock_surface"],
        ["lock_auth"],
    )
}

/// Appends one typed failure record for a PAM or session-lock backend failure. This is pure
/// diagnostics: it never changes the lock decision and never writes the typed password.
///
/// Unit tests drive the PAM flow with mocks and fault-injected names, many times per run. They
/// must not append those records to the developer's live session log, so test builds skip the write.
pub fn record_failure(stage: &str, cause: impl std::fmt::Display) {
    use flamewm_session_core::diagnostics::{FailureCode, FailureRecord, append_record};
    if cfg!(test) {
        return;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let log = failure_log_path(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
        current_uid(),
    );
    let record = FailureRecord::at_now(
        stage,
        FailureCode::SubsystemError,
        cause.to_string(),
        pam_failure_blast_radius(),
        false,
    );
    if let Err(error) = append_record(&log, &record) {
        flamewm_api::diag_eprintln!("flamewm-lock: failure record write failed: {error}");
    }
}

/// Where failure records go: the XDG or HOME session log, else the per-uid `/tmp` fallback. The
/// fallback is per user so one local account cannot direct another user's records.
#[must_use]
pub fn failure_log_path(xdg_state_home: Option<&OsStr>, home: Option<&Path>, uid: u32) -> PathBuf {
    let fallback = flamewm_session_core::diagnostics::fallback_log_path(uid);
    flamewm_session_core::diagnostics::session_log_path(xdg_state_home, home, &fallback)
}

fn current_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { geteuid() }
}

/// Machine service directory, searched first.
const MACHINE_PAM_DIR: &str = "/etc/pam.d";
/// Vendor service directory, searched when the machine directory has no file for the service.
const VENDOR_PAM_DIR: &str = "/usr/lib/pam.d";
/// Single-file configuration, read only when no machine service directory exists.
const LEGACY_PAM_CONF: &str = "/etc/pam.conf";

/// True when libpam finds a configuration for [`SERVICE`]. Without one, libpam falls back to the
/// `other` rules, which are not written for this program, so a lock taken then may never unlock.
#[must_use]
pub fn service_configured() -> bool {
    service_configured_in(
        Path::new(MACHINE_PAM_DIR),
        Path::new(VENDOR_PAM_DIR),
        Path::new(LEGACY_PAM_CONF),
        SERVICE,
    )
}

/// Deepest include chain followed when checking a service file. Deeper nesting counts as broken.
const MAX_INCLUDE_DEPTH: usize = 8;

/// Same lookup as libpam: the machine file, then the vendor file, and `pam.conf` only when the
/// machine directory does not exist. A file found there must also provide the `auth` and
/// `account` groups through its own rules or includes: libpam takes any group the file lacks from
/// `other`, and a missing include makes the file unusable.
fn service_configured_in(machine: &Path, vendor: &Path, legacy: &Path, service: &str) -> bool {
    let dirs = [machine, vendor];
    if dirs.iter().any(|dir| dir.join(service).is_file()) {
        return matches!(provided_groups(&dirs, service, 0), Some((true, true)));
    }
    !machine.is_dir()
        && std::fs::read_to_string(legacy).is_ok_and(|text| pam_conf_declares(&text, service))
}

/// The `(auth, account)` groups a pam.d file provides, following `@include`, `include` and
/// `substack` lines through the same directories. `None` when a file is missing or unreadable, an
/// include line has no target, or a chain nests deeper than [`MAX_INCLUDE_DEPTH`].
fn provided_groups(dirs: &[&Path], name: &str, depth: usize) -> Option<(bool, bool)> {
    if depth > MAX_INCLUDE_DEPTH {
        return None;
    }
    let path = dirs
        .iter()
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())?;
    let text = std::fs::read_to_string(path).ok()?;
    let mut groups = (false, false);
    for line in rule_lines(&text) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        match fields.as_slice() {
            ["@include", target, ..] => {
                let (auth, account) = provided_groups(dirs, target, depth + 1)?;
                groups.0 |= auth;
                groups.1 |= account;
            }
            ["@include"] | [_, "include" | "substack"] => return None,
            [group, "include" | "substack", target, ..] => {
                let (auth, account) = provided_groups(dirs, target, depth + 1)?;
                match *group {
                    "auth" => groups.0 |= auth,
                    "account" => groups.1 |= account,
                    _ => {}
                }
            }
            [group, ..] => match *group {
                "auth" => groups.0 = true,
                "account" => groups.1 = true,
                _ => {}
            },
            [] => {}
        }
    }
    Some(groups)
}

/// Non-blank, non-comment lines of a pam.d or pam.conf text, trimmed.
fn rule_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// Whether a `pam.conf` text has a rule line whose first field names `service`.
fn pam_conf_declares(text: &str, service: &str) -> bool {
    rule_lines(text).any(|line| line.split_whitespace().next() == Some(service))
}

/// Retires cached session probes after a rejected attempt, so the next attempt reprobes backend
/// selection (kwallet, keyring, plugins) and a hardware key plugged in between retries is seen.
/// Called by the event loops once per applied verdict; the reducer itself reads no global state.
/// PAM has already rejected the attempt, so this cannot weaken the lock.
pub fn retire_probes_after_attempt(outcome: Outcome) {
    if matches!(outcome, Outcome::Denied | Outcome::Unavailable) {
        flamewm_session_core::invalidate_session_probes();
    }
}

/// Runs the transaction and maps every outcome to a lock decision.
pub fn run_flow(session: &mut dyn PamSession) -> Outcome {
    if let Err(code) = session.start() {
        record_failure("pam", format!("pam_start failed with code {code}"));
        return Outcome::Unavailable;
    }
    let auth = session.authenticate();
    let outcome = if auth == PAM_SUCCESS {
        match session.acct_mgmt() {
            PAM_SUCCESS => Outcome::Unlocked,
            PAM_NEW_AUTHTOK_REQD => {
                record_failure("pam", "pam_acct_mgmt requires a new authentication token");
                Outcome::PasswordExpired
            }
            code => {
                record_failure("pam", format!("pam_acct_mgmt failed with code {code}"));
                Outcome::Denied
            }
        }
    } else if auth == PAM_AUTH_ERR || auth == PAM_USER_UNKNOWN {
        Outcome::Denied
    } else {
        record_failure("pam", format!("pam_authenticate failed with code {auth}"));
        Outcome::Unavailable
    };
    session.end(if outcome == Outcome::Unlocked {
        PAM_SUCCESS
    } else {
        PAM_AUTH_ERR
    });
    outcome
}

/// Authenticates `username` with `password` through the `flamewm-lock` PAM service.
#[must_use]
pub fn authenticate(username: &str, password: &str) -> Outcome {
    authenticate_with(&LIBRARY_NAMES, username, password)
}

/// Same fail-closed path as [`authenticate`], with the library names injected. Production
/// passes the production `LIBRARY_NAMES`; tests pass a name that cannot load to fault-inject
/// an absent PAM backend through the real entry point, without changing process state or
/// adding a dependency.
#[must_use]
pub fn authenticate_with(names: &[&str], username: &str, password: &str) -> Outcome {
    let library = match DynamicPam::load_from(names) {
        Ok(library) => library,
        Err(error) => {
            record_failure("pam", format!("PAM library unavailable: {error}"));
            return Outcome::Unavailable;
        }
    };
    let mut session = match library.session(username, password) {
        Ok(session) => session,
        Err(error) => {
            record_failure("pam", format!("PAM session setup failed: {error}"));
            return Outcome::Unavailable;
        }
    };
    run_flow(&mut session)
}

struct DynamicPam {
    handle: *mut c_void,
    start: PamStartFn,
    authenticate: PamCallFn,
    acct_mgmt: PamCallFn,
    end: PamCallFn,
}

impl DynamicPam {
    fn load_from(names: &[&str]) -> Result<Self, String> {
        let handle = open_any(names)?;
        // SAFETY: each symbol is a documented libpam entry point; `F` is a fn pointer
        // type matching its C signature.
        let resolved = (|| -> Result<Self, String> {
            unsafe {
                Ok(Self {
                    handle,
                    start: resolve(handle, b"pam_start\0")?,
                    authenticate: resolve(handle, b"pam_authenticate\0")?,
                    acct_mgmt: resolve(handle, b"pam_acct_mgmt\0")?,
                    end: resolve(handle, b"pam_end\0")?,
                })
            }
        })();
        if resolved.is_err() {
            // SAFETY: `handle` came from a successful dlopen and is not used after this.
            unsafe { dlclose(handle) };
        }
        resolved
    }

    fn session(&self, username: &str, password: &str) -> Result<LibPamSession<'_>, String> {
        let answers = Box::new(Answers {
            username: username.to_string(),
            password: password.to_string(),
        });
        let conv = Box::new(PamConv {
            conv: Some(conversation),
            appdata_ptr: &raw const *answers as *mut c_void,
        });
        Ok(LibPamSession {
            library: self,
            handle: ptr::null_mut(),
            user: CString::new(username).map_err(|error| error.to_string())?,
            _answers: answers,
            conv,
        })
    }
}

impl Drop for DynamicPam {
    fn drop(&mut self) {
        // SAFETY: `handle` is the dlopen handle owned by this value.
        unsafe { dlclose(self.handle) };
    }
}

/// Typed answers handed to libpam through `appdata`. The password copy is wiped on drop. Residual
/// risk, owned by libpam: the module may keep its own copy of the password it was given during the
/// call, and `pam_end` does not scrub it. Rust cannot reach those bytes, so they are not wiped here.
struct Answers {
    username: String,
    password: String,
}

impl Drop for Answers {
    fn drop(&mut self) {
        wipe(&mut self.password);
        wipe(&mut self.username);
    }
}

/// Reply strings built for one conversation call. libpam receives its own calloc'd copies, so
/// these intermediates are wiped on every exit path, including the early `PAM_BUF_ERR` returns.
struct Replies(Vec<Option<String>>);

impl Drop for Replies {
    fn drop(&mut self) {
        for reply in self.0.iter_mut().flatten() {
            wipe(reply);
        }
    }
}

struct LibPamSession<'a> {
    library: &'a DynamicPam,
    handle: *mut c_void,
    user: CString,
    // Boxed so the addresses handed to libpam stay stable across moves. Read only through
    // `appdata_ptr`; the field keeps the allocation alive and wipes it on drop.
    _answers: Box<Answers>,
    conv: Box<PamConv>,
}

impl PamSession for LibPamSession<'_> {
    fn start(&mut self) -> Result<(), c_int> {
        let service = CString::new(SERVICE).map_err(|_| PAM_SYSTEM_ERR)?;
        // SAFETY: strings and conv struct outlive the call; `handle` is an out-pointer.
        let rc = unsafe {
            (self.library.start)(
                service.as_ptr(),
                self.user.as_ptr(),
                &raw const *self.conv,
                &raw mut self.handle,
            )
        };
        if rc == PAM_SUCCESS { Ok(()) } else { Err(rc) }
    }

    fn authenticate(&mut self) -> c_int {
        // SAFETY: `handle` was produced by a successful pam_start.
        unsafe { (self.library.authenticate)(self.handle, 0) }
    }

    fn acct_mgmt(&mut self) -> c_int {
        // SAFETY: `handle` was produced by a successful pam_start.
        unsafe { (self.library.acct_mgmt)(self.handle, 0) }
    }

    fn end(&mut self, status: c_int) {
        if !self.handle.is_null() {
            // SAFETY: `handle` is consumed here and nulled so it cannot be reused.
            unsafe { (self.library.end)(self.handle, status) };
            self.handle = ptr::null_mut();
        }
    }
}

unsafe extern "C" fn conversation(
    count: c_int,
    messages: *mut *const PamMessage,
    responses: *mut *mut PamResponse,
    appdata: *mut c_void,
) -> c_int {
    if count <= 0 || count > PAM_MAX_NUM_MSG || messages.is_null() || responses.is_null() {
        return PAM_CONV_ERR;
    }
    if appdata.is_null() {
        return PAM_CONV_ERR;
    }
    // SAFETY: appdata is the `Answers` box kept alive for the whole PAM call.
    let answers = unsafe { &*(appdata as *const Answers) };
    let count_usize = count as usize;
    let mut styles = Vec::with_capacity(count_usize);
    for index in 0..count_usize {
        // SAFETY: libpam passes `count` message pointers; each must be non-null.
        let message = unsafe { *messages.add(index) };
        if message.is_null() {
            return PAM_CONV_ERR;
        }
        // SAFETY: `message` was checked non-null above.
        styles.push(unsafe { (*message).msg_style });
    }
    let replies = Replies(
        match build_replies(&styles, &answers.password, &answers.username) {
            Ok(replies) => replies,
            Err(code) => return code,
        },
    );
    // SAFETY: calloc returns zeroed memory; libpam releases it with free().
    let array =
        unsafe { calloc(count_usize, std::mem::size_of::<PamResponse>()) }.cast::<PamResponse>();
    if array.is_null() {
        return PAM_BUF_ERR;
    }
    for (index, reply) in replies.0.iter().enumerate() {
        let Some(text) = reply else { continue };
        let len = text.len();
        // SAFETY: allocates len + 1 zeroed bytes for a NUL-terminated copy.
        let buffer = unsafe { calloc(len + 1, 1) }.cast::<c_char>();
        if buffer.is_null() {
            // SAFETY: `array` and earlier buffers were allocated by calloc above.
            unsafe { free_responses(array, count_usize) };
            return PAM_BUF_ERR;
        }
        // SAFETY: `buffer` has room for `len` bytes; `array[index]` is in range. `text` lives
        // until `replies` is dropped at the end of this call, after libpam has its copy.
        unsafe {
            ptr::copy_nonoverlapping(text.as_ptr(), buffer.cast::<u8>(), len);
            (*array.add(index)).resp = buffer;
        }
    }
    // `replies` (and every intermediate password string) is wiped when this function returns.
    // SAFETY: `responses` was checked non-null; libpam takes ownership of `array`.
    unsafe { *responses = array };
    PAM_SUCCESS
}

/// # Safety
/// `array` must hold `count` `PamResponse` entries allocated with calloc.
unsafe fn free_responses(array: *mut PamResponse, count: usize) {
    for index in 0..count {
        // SAFETY: index is within the calloc'ed array.
        let resp = unsafe { (*array.add(index)).resp };
        if resp.is_null() {
            continue;
        }
        // SAFETY: a non-null `resp` was calloc'ed and NUL-terminated by the conversation callback
        // before it was stored, so the string length is in bounds.
        let len = unsafe { CStr::from_ptr(resp) }.to_bytes().len();
        // SAFETY: the `len` bytes before the terminator belong to this live calloc'ed block.
        unsafe { wipe_bytes(std::slice::from_raw_parts_mut(resp.cast::<u8>(), len)) };
        // SAFETY: `resp` came from calloc and is freed exactly once here.
        unsafe { free(resp.cast::<c_void>()) };
    }
    // SAFETY: `array` came from calloc.
    unsafe { free(array.cast::<c_void>()) };
}

/// # Safety
/// `handle` must be a live dlopen handle and `F` a fn pointer type matching the symbol.
unsafe fn resolve<F: Copy>(handle: *mut c_void, symbol: &'static [u8]) -> Result<F, String> {
    // SAFETY: `handle` is live and `symbol` is NUL-terminated.
    let raw = unsafe { dlsym(handle, symbol.as_ptr().cast::<c_char>()) };
    if raw.is_null() {
        return Err(format!(
            "missing symbol {}",
            String::from_utf8_lossy(&symbol[..symbol.len() - 1])
        ));
    }
    // SAFETY: `F` is a pointer-sized fn pointer type per the caller contract.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&raw) })
}

fn open_any(names: &[&str]) -> Result<*mut c_void, String> {
    for name in names {
        let c_name = CString::new(*name).map_err(|error| error.to_string())?;
        // SAFETY: `c_name` is NUL-terminated and alive for the call.
        let handle = unsafe { dlopen(c_name.as_ptr(), RTLD_NOW) };
        if !handle.is_null() {
            return Ok(handle);
        }
    }
    // SAFETY: dlerror only reads thread-local state.
    let last = unsafe { dlerror() };
    let detail = if last.is_null() {
        String::from("no detail")
    } else {
        // SAFETY: non-null dlerror result is a NUL-terminated message.
        unsafe { CStr::from_ptr(last) }
            .to_string_lossy()
            .into_owned()
    };
    Err(format!(
        "unable to load any of {}: {detail}",
        names.join(", ")
    ))
}

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

unsafe extern "C" {
    fn calloc(count: usize, size: usize) -> *mut c_void;
    fn free(pointer: *mut c_void);
    fn geteuid() -> u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockSession {
        start: Result<(), c_int>,
        auth: c_int,
        acct: c_int,
        ended_with: Option<c_int>,
    }

    impl PamSession for MockSession {
        fn start(&mut self) -> Result<(), c_int> {
            self.start
        }
        fn authenticate(&mut self) -> c_int {
            self.auth
        }
        fn acct_mgmt(&mut self) -> c_int {
            self.acct
        }
        fn end(&mut self, status: c_int) {
            self.ended_with = Some(status);
        }
    }

    fn mock(start: Result<(), c_int>, auth: c_int, acct: c_int) -> MockSession {
        MockSession {
            start,
            auth,
            acct,
            ended_with: None,
        }
    }

    #[test]
    fn success_with_valid_account_unlocks() {
        let mut session = mock(Ok(()), PAM_SUCCESS, PAM_SUCCESS);
        assert_eq!(run_flow(&mut session), Outcome::Unlocked);
        assert_eq!(session.ended_with, Some(PAM_SUCCESS));
    }

    #[test]
    fn wrong_password_is_denied_and_stays_locked() {
        let mut session = mock(Ok(()), PAM_AUTH_ERR, PAM_SUCCESS);
        assert_eq!(run_flow(&mut session), Outcome::Denied);
        assert_eq!(session.ended_with, Some(PAM_AUTH_ERR));
    }

    #[test]
    fn pam_start_failure_is_unavailable() {
        let mut session = mock(Err(PAM_SYSTEM_ERR), PAM_SUCCESS, PAM_SUCCESS);
        assert_eq!(run_flow(&mut session), Outcome::Unavailable);
        assert_eq!(session.ended_with, None);
    }

    #[test]
    fn other_authenticate_errors_fail_closed() {
        let mut session = mock(Ok(()), PAM_CONV_ERR, PAM_SUCCESS);
        assert_eq!(run_flow(&mut session), Outcome::Unavailable);
    }

    #[test]
    fn conversation_replies_follow_prompt_style() {
        let replies = build_replies(
            &[
                PAM_PROMPT_ECHO_OFF,
                PAM_PROMPT_ECHO_ON,
                PAM_ERROR_MSG,
                PAM_TEXT_INFO,
            ],
            "secret",
            "alice",
        );
        assert_eq!(
            replies,
            Ok(vec![
                Some("secret".to_string()),
                Some("alice".to_string()),
                None,
                None
            ])
        );
    }

    #[test]
    fn unknown_prompt_style_is_a_conversation_error() {
        assert_eq!(build_replies(&[99], "secret", "alice"), Err(PAM_CONV_ERR));
    }

    #[test]
    fn new_token_required_after_valid_password_stays_locked_as_expired() {
        let mut session = mock(Ok(()), PAM_SUCCESS, PAM_NEW_AUTHTOK_REQD);
        assert_eq!(run_flow(&mut session), Outcome::PasswordExpired);
        assert_eq!(session.ended_with, Some(PAM_AUTH_ERR));
    }

    #[test]
    fn expired_account_after_valid_password_stays_locked_as_denied() {
        let mut session = mock(Ok(()), PAM_SUCCESS, 13);
        assert_eq!(run_flow(&mut session), Outcome::Denied);
        assert_eq!(session.ended_with, Some(PAM_AUTH_ERR));
    }

    #[test]
    fn failure_log_prefers_xdg_then_home_then_per_uid_fallback() {
        assert_eq!(
            failure_log_path(
                Some(OsStr::new("/xdg/state")),
                Some(Path::new("/home/a")),
                1000
            ),
            PathBuf::from("/xdg/state/flamewm/session.log")
        );
        assert_eq!(
            failure_log_path(None, Some(Path::new("/home/a")), 1000),
            PathBuf::from("/home/a/.local/state/flamewm/session.log")
        );
        // No HOME and no XDG: never the shared fixed /tmp name, always the caller's uid.
        let fallback = failure_log_path(None, None, 1234);
        assert_eq!(fallback, PathBuf::from("/tmp/flamewm-session-1234.log"));
        assert_ne!(fallback, PathBuf::from("/tmp/flamewm-session.log"));
    }

    #[test]
    fn service_lookup_follows_libpam_directories() {
        let root = std::env::temp_dir().join(format!("flamewm-lock-pam-{}", std::process::id()));
        let machine = root.join("etc-pam.d");
        let vendor = root.join("usr-lib-pam.d");
        let legacy = root.join("pam.conf");
        let absent = root.join("absent");
        std::fs::create_dir_all(&machine).expect("create machine dir");
        std::fs::create_dir_all(&vendor).expect("create vendor dir");
        std::fs::write(&legacy, format!("{SERVICE} auth required pam_unix.so\n"))
            .expect("write pam.conf");
        // No service file anywhere, and the machine directory exists: pam.conf is not consulted.
        assert!(!service_configured_in(&machine, &vendor, &legacy, SERVICE));
        // A vendor file alone is enough, as libpam uses it when the machine file is absent, but
        // its includes must exist too.
        std::fs::write(
            vendor.join(SERVICE),
            "@include common-auth\n@include common-account\n",
        )
        .expect("write vendor");
        assert!(!service_configured_in(&machine, &vendor, &legacy, SERVICE));
        std::fs::write(vendor.join("common-auth"), "auth required pam_unix.so\n")
            .expect("write common-auth");
        std::fs::write(
            vendor.join("common-account"),
            "account required pam_unix.so\n",
        )
        .expect("write common-account");
        assert!(service_configured_in(&machine, &vendor, &legacy, SERVICE));
        // With no machine directory at all, a pam.conf entry for the service is enough.
        assert!(service_configured_in(&absent, &absent, &legacy, SERVICE));
        assert!(!service_configured_in(
            &absent,
            &absent,
            &root.join("none"),
            SERVICE
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn service_file_must_provide_both_groups_through_includes() {
        let root =
            std::env::temp_dir().join(format!("flamewm-lock-pam-groups-{}", std::process::id()));
        let dir = root.join("pam.d");
        let absent = root.join("absent");
        std::fs::create_dir_all(&dir).expect("create pam.d");
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).expect("write");
        let check = |service: &str| service_configured_in(&dir, &absent, &absent, service);
        write(
            "direct",
            "auth required pam_unix.so\naccount required pam_unix.so\n",
        );
        assert!(check("direct"));
        // No account rules here: libpam would take the account group from `other`.
        write("no-account", "auth required pam_unix.so\n");
        assert!(!check("no-account"));
        // Both groups reached through `substack` and `include` lines.
        write("stack", "auth substack shared\naccount include shared\n");
        write(
            "shared",
            "auth required pam_unix.so\naccount required pam_unix.so\n",
        );
        assert!(check("stack"));
        // A group reached only through an include of the wrong type stays missing.
        write(
            "wrong-type",
            "auth include account-only\naccount required pam_unix.so\n",
        );
        write("account-only", "account required pam_unix.so\n");
        assert!(!check("wrong-type"));
        // An `@include` whose file is missing makes the whole service unusable.
        write(
            "broken",
            "@include gone\nauth required pam_unix.so\naccount required pam_unix.so\n",
        );
        assert!(!check("broken"));
        // A bare `include` line has no target.
        write("no-target", "auth include\naccount required pam_unix.so\n");
        assert!(!check("no-target"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn pam_conf_matches_only_the_service_name_field() {
        assert!(pam_conf_declares(
            "# comment\n  flamewm-lock auth required pam_unix.so\n",
            SERVICE
        ));
        assert!(!pam_conf_declares(
            "other auth required pam_deny.so\n# flamewm-lock auth\n",
            SERVICE
        ));
    }

    #[test]
    fn missing_libpam_stays_locked() {
        assert!(DynamicPam::load_from(&["libflamewm-no-such-pam.so.0"]).is_err());
    }

    /// Pure decision recorded for a dlopen miss: the cover stays up with the rest of the session,
    /// and only authentication is degraded. No record write or real PAM load is needed.
    #[test]
    fn pam_load_failure_decision_keeps_the_cover_and_loses_only_auth() {
        let blast = pam_failure_blast_radius();
        assert_eq!(
            blast.still_works,
            vec!["session", "shell", "wm", "lock_surface"]
        );
        assert_eq!(blast.degraded, vec!["lock_auth"]);
    }

    /// dlopen miss, end to end through the reducer: the load fails, `authenticate` maps that
    /// failure to `Unavailable` (the only non-unlocking outcome for a missing backend), and the
    /// lock state stays locked with a visible status and input still accepted.
    #[test]
    fn dlopen_miss_leaves_the_reducer_locked_with_a_cover() {
        use std::time::Instant;

        use crate::state::{Key, LockState, Status};

        assert!(DynamicPam::load_from(&["libflamewm-no-such-pam.so.0"]).is_err());
        let now = Instant::now();
        let mut state = LockState::default();
        state.key(Key::Char('x'), now);
        state.begin_authentication(now);
        assert!(!state.finish(Outcome::Unavailable, now));
        assert_eq!(state.status(), Status::Unavailable);
        assert!(state.accepts_input(now));
    }

    /// Fault injection through the entry point itself: an absent PAM backend never returns
    /// `Unlocked`, whatever the credentials, and the reducer keeps the cover up.
    #[test]
    fn absent_pam_backend_never_unlocks() {
        use std::time::Instant;

        use crate::state::{LockState, Status};

        let names = ["libflamewm-no-such-pam.so.0"];
        for (user, password) in [("alice", "secret"), ("", ""), ("root\0", "pw")] {
            let outcome = authenticate_with(&names, user, password);
            assert_eq!(outcome, Outcome::Unavailable);
            let now = Instant::now();
            let mut state = LockState::default();
            state.begin_authentication(now);
            assert!(!state.finish(outcome, now));
            assert_eq!(state.status(), Status::Unavailable);
        }
    }

    /// The unknown-account branch is a denial, not a success: an account that may not log in
    /// must never release the lock even when the account-management double would accept it.
    #[test]
    fn unknown_pam_user_is_denied_not_unlocked() {
        let mut session = mock(Ok(()), PAM_USER_UNKNOWN, PAM_SUCCESS);
        assert_eq!(run_flow(&mut session), Outcome::Denied);
        assert_eq!(session.ended_with, Some(PAM_AUTH_ERR));
    }

    #[test]
    fn worker_slots_cap_live_workers_and_free_on_drop() {
        let pool = WorkerSlots::new(2);
        let first = WorkerSlot::claim(&pool).expect("first slot");
        let second = WorkerSlot::claim(&pool).expect("second slot");
        assert!(
            WorkerSlot::claim(&pool).is_none(),
            "a third worker is refused"
        );
        drop(first);
        assert!(
            WorkerSlot::claim(&pool).is_some(),
            "a given-back slot is claimable again"
        );
        drop(second);
    }

    #[test]
    fn a_panicking_worker_gives_its_slot_back() {
        let pool = WorkerSlots::new(1);
        let slot = WorkerSlot::claim(&pool).expect("slot");
        let joined = std::thread::spawn(move || {
            let _slot = slot;
            panic!("worker failure");
        })
        .join();
        assert!(joined.is_err(), "the worker unwound");
        assert!(
            WorkerSlot::claim(&pool).is_some(),
            "unwinding frees the slot"
        );
    }

    #[test]
    fn wait_for_free_wakes_when_a_slot_is_given_back() {
        let pool = WorkerSlots::new(1);
        let slot = WorkerSlot::claim(&pool).expect("slot");
        assert!(!pool.wait_for_free(std::time::Duration::from_millis(10)));
        drop(slot);
        assert!(pool.wait_for_free(std::time::Duration::from_secs(1)));
    }
}
