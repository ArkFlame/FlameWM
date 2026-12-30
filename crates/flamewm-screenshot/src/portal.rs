//! `org.freedesktop.impl.portal.Screenshot` backend, served on the session bus by `flamewm-screenshot --portal`.
//!
//! `xdg-desktop-portal` forwards `Screenshot(handle, app_id, window, options)` here and takes the
//! answer as the reply itself: `(response u, results a{sv})`, with `uri` holding the saved PNG.
//! `interactive=true` is refused with response 2 because the selection UI is not served by this
//! backend. Non-interactive calls are also refused with response 2 until a consent source exists
//! (see `CONSENT_SOURCE_AVAILABLE`), so nothing is written without the user's consent. The pixels
//! come from the full output: zwlr-screencopy on a native Wayland session, the X11 root otherwise.
//!
//! `org.freedesktop.impl.portal.Inhibit` (`portal_inhibit.rs`) is served on the same name and path. Its
//! idle inhibitions are taken from `org.freedesktop.ScreenSaver`, so the window manager's idle lock sees them.
//!
//! The bus is driven through `flamewm-dbus-reactor::BusPump`, the owner of D-Bus I/O.

use std::cell::RefCell;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flamewm_dbus_reactor::{
    BusKind, BusPump, Message, MessageDisposition, MessageItem, MessageItemDict, Signature,
};

use crate::capture::{self, Image};
use crate::portal_inhibit;
use crate::portal_settings;
use crate::screencast;
use crate::wayland;

/// Well-known name the portal frontend activates (`packaging/dbus-1/...service`).
pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.flamewm";
pub(crate) const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.impl.portal.Screenshot";
const MEMBER: &str = "Screenshot";

/// Portal response codes: 0 success, 2 other failure.
const RESPONSE_SUCCESS: u32 = 0;
pub const RESPONSE_OTHER: u32 = 2;

/// `dbus::Channel::read_write` casts its millisecond timeout to a C `int`; `u32::MAX` becomes `-1`,
/// libdbus's "wait forever". The wait wakes on bus fd activity (activation calls, name-owner
/// signals); only a connection failure ends the serve loop, and an idle bus costs zero wakeups.
const WAIT_UNTIL_ACTIVITY: Duration = Duration::from_millis(u32::MAX as u64);
/// While a screencast session is live, the longest wait before its consumer is looked at again.
const LIVE_SESSION_TICK: Duration = Duration::from_secs(1);

/// The validated arguments of one `Screenshot` call.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub interactive: bool,
}

/// Parses `(o handle, s app_id, s window_identifier, a{sv} options)`. A missing `interactive`
/// option means false, as the portal specifies.
pub fn parse_request(items: &[MessageItem]) -> Result<Request, String> {
    let [handle, app_id, window, options] = items else {
        return Err(format!("expected 4 arguments, got {}", items.len()));
    };
    if !matches!(handle, MessageItem::ObjectPath(_)) {
        return Err("handle must be an object path".into());
    }
    if !matches!(app_id, MessageItem::Str(_)) || !matches!(window, MessageItem::Str(_)) {
        return Err("app_id and window_identifier must be strings".into());
    }
    let MessageItem::Dict(dict) = options else {
        return Err("options must be a dictionary".into());
    };
    let mut interactive = false;
    for (key, value) in dict.clone().into_vec() {
        let (MessageItem::Str(key), MessageItem::Variant(value)) = (key, value) else {
            return Err("options must map strings to variants".into());
        };
        if key == "interactive" {
            // libdbus may surface the `v` wrapper of `a{sv}` values once more than the schema says.
            let mut inner = *value;
            while let MessageItem::Variant(next) = inner {
                inner = *next;
            }
            let MessageItem::Bool(flag) = inner else {
                return Err("option interactive must be a boolean".into());
            };
            interactive = flag;
        }
    }
    Ok(Request { interactive })
}

/// The reply body `(u response, a{sv} results)`. `uri` is present only on success.
pub fn reply_items(response: u32, uri: Option<&str>) -> Result<Vec<MessageItem>, String> {
    let entries = uri.map_or_else(Vec::new, |uri| vec![("uri", MessageItem::Str(uri.into()))]);
    reply_dict(response, entries)
}

/// The reply body `(u response, a{sv} results)` for any `(key, value)` results.
pub fn reply_dict(
    response: u32,
    entries: Vec<(&str, MessageItem)>,
) -> Result<Vec<MessageItem>, String> {
    let entries: Vec<(MessageItem, MessageItem)> = entries
        .into_iter()
        .map(|(key, value)| {
            (
                MessageItem::Str(key.into()),
                MessageItem::Variant(Box::new(value)),
            )
        })
        .collect();
    let dict = MessageItemDict::new(entries, signature("s")?, signature("v")?)
        .map_err(|e| format!("results dictionary: {e:?}"))?;
    let results = MessageItem::Dict(dict);
    Ok(vec![MessageItem::UInt32(response), results])
}

fn signature(s: &str) -> Result<Signature<'static>, String> {
    Signature::new(s).map_err(|e| format!("signature {s}: {e}"))
}

/// `file://` URI for an absolute path, percent-encoding everything outside the unreserved set and `/`.
pub fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt as _;
    format!(
        "file://{}",
        flamewm_api::uri::percent_encode_path(path.as_os_str().as_bytes())
    )
}

/// `$HOME/Pictures/Screenshots`, the portal's conventional screenshot folder.
fn output_dir() -> Result<PathBuf, String> {
    let home = flamewm_api::paths::home_dir().ok_or("HOME is not set")?;
    Ok(home.join("Pictures").join("Screenshots"))
}

/// Backends of the full-output fallback chain, in priority order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    Portal,
    Screencopy,
    X11,
}

impl Backend {
    fn as_str(self) -> &'static str {
        match self {
            Self::Portal => "portal",
            Self::Screencopy => "screencopy",
            Self::X11 => "x11",
        }
    }
}

/// Which backends this host may attempt. Pure data; no I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Availability {
    portal: bool,
    screencopy: bool,
    x11: bool,
}

/// No portal client exists here: `BUS_NAME` is the impl-portal backend this process serves,
/// so there is no frontend to call. The slot stays first in the chain for a future client.
/// No KDE/xfce/smithay precedent supplies a portal-client fallback chain, so local source rules.
const PORTAL_CLIENT_AVAILABLE: bool = false;

/// Pure chain chooser: portal, then screencopy, then x11; skip unavailable backends.
/// No I/O, no panic: the same input always yields the same ordered chain.
fn choose_chain(a: Availability) -> Vec<Backend> {
    [
        (a.portal, Backend::Portal),
        (a.screencopy, Backend::Screencopy),
        (a.x11, Backend::X11),
    ]
    .into_iter()
    .filter_map(|(available, backend)| available.then_some(backend))
    .collect()
}

/// The only impure step: read the environment to decide which backends may be tried.
fn probe_availability() -> Availability {
    let session_bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some();
    Availability {
        portal: PORTAL_CLIENT_AVAILABLE && session_bus,
        screencopy: std::env::var_os("WAYLAND_DISPLAY").is_some(),
        x11: std::env::var_os("DISPLAY").is_some(),
    }
}

/// Renders one line: each backend's name and why it worked or did not.
fn report_attempts(attempts: &[(Backend, Result<(), String>)]) -> String {
    attempts
        .iter()
        .map(|(backend, outcome)| match outcome {
            Ok(()) => format!("{}: ok", backend.as_str()),
            Err(reason) => format!("{}: {reason}", backend.as_str()),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Full-output pixels through one ordered fallback chain, with a single consolidated report.
/// Screencopy Ok(None) is an unavailable backend; Err is recorded, never silently replaced.
fn capture_full_output() -> Result<Image, String> {
    let chain = choose_chain(probe_availability());
    let mut attempts: Vec<(Backend, Result<(), String>)> = Vec::new();
    let mut image = None;

    for backend in [Backend::Portal, Backend::Screencopy, Backend::X11] {
        if image.is_some() {
            attempts.push((backend, Err("skipped".into())));
            continue;
        }
        if !chain.contains(&backend) {
            let reason = if backend == Backend::Portal {
                "unavailable (no portal client)"
            } else {
                "unavailable"
            };
            attempts.push((backend, Err(reason.into())));
            continue;
        }
        let outcome = match backend {
            Backend::Portal => Err("unavailable (no portal client)".into()),
            Backend::Screencopy => match wayland::decide(wayland::capture_output(false)) {
                wayland::Decision::Captured(captured) => {
                    image = Some(captured);
                    Ok(())
                }
                wayland::Decision::Fallback => Err("unavailable".into()),
                // A refused or broken screencopy stops the chain: the X11 root must never be read
                // in its place (a locked session would expose hidden windows).
                wayland::Decision::Refuse(error) => {
                    attempts.push((backend, Err(error.to_string())));
                    return Err(format!(
                        "capture refused, X11 fallback blocked: {}",
                        report_attempts(&attempts)
                    ));
                }
            },
            Backend::X11 => match capture::capture_root() {
                Ok(captured) => {
                    image = Some(captured);
                    Ok(())
                }
                Err(error) => Err(error),
            },
        };
        attempts.push((backend, outcome));
    }

    let report = report_attempts(&attempts);
    match image {
        Some(image) => {
            eprintln!("flamewm-screenshot portal: capture chain: {report}");
            Ok(image)
        }
        None => Err(format!("capture chain: {report}")),
    }
}

/// Captures, encodes and saves one PNG; returns its `file://` URI.
fn capture_to_file() -> Result<String, String> {
    let image = capture_full_output()?;
    let name = format!("Screenshot-{}.png", flamewm_api::clock::unix_nanos());
    let path = output_dir()?.join(name);
    crate::new_file(&path, |file| image.write_png(file))?;
    Ok(file_uri(&path))
}

/// No consent source exists to this backend: the frontend's permission store is not consulted here
/// and no prompt UI is served. A non-interactive call would otherwise write a full-output PNG to
/// `Pictures/Screenshots` with no user consent, so every such call is refused (response 2,
/// fail-closed) until a consent source is wired in and this flag flips.
const CONSENT_SOURCE_AVAILABLE: bool = false;

/// Answers one call: `(response, uri)`. Every failure becomes response 2 and a stderr line.
fn answer(request: &Request) -> (u32, Option<String>) {
    if request.interactive {
        eprintln!("flamewm-screenshot portal: interactive screenshots are not supported");
        return (RESPONSE_OTHER, None);
    }
    if !CONSENT_SOURCE_AVAILABLE {
        eprintln!("flamewm-screenshot portal: refused non-interactive capture: no consent source");
        return (RESPONSE_OTHER, None);
    }
    match capture_to_file() {
        Ok(uri) => (RESPONSE_SUCCESS, Some(uri)),
        Err(error) => {
            eprintln!("flamewm-screenshot portal: {error}");
            (RESPONSE_OTHER, None)
        }
    }
}

/// Longest the D-Bus loop waits for the refresh probe. The probe talks to a compositor or X server,
/// which may be hung; past this deadline the session paces at the default instead of blocking.
const REFRESH_PROBE_TIMEOUT: Duration = Duration::from_millis(250);

/// Set while a refresh probe thread is outstanding. A hung server then leaves at most one probe
/// thread behind: later `Start` calls read 0 (unknown) at once instead of spawning more.
static REFRESH_PROBE_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Frees the in-flight slot when the probe ends, including when it panics.
struct RefreshProbeSlot;

impl Drop for RefreshProbeSlot {
    fn drop(&mut self) {
        REFRESH_PROBE_IN_FLIGHT.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Refresh of the output a screencast paces against, in whole Hz; 0 when unknown. Wayland is asked
/// under a Wayland session and X11 otherwise, so a session never reads `XWayland`'s timing by mistake.
/// The probe runs on a worker thread with a `REFRESH_PROBE_TIMEOUT` deadline; a timeout, a panic or
/// a busy probe slot all yield 0 (paced at 60). Only the pacing rate depends on this value: consent
/// and lock checks run in `answer` and are not touched here.
fn current_output_refresh_hz() -> u32 {
    use std::sync::atomic::Ordering;

    let wayland_session = std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("WAYLAND_SOCKET").is_some();
    if REFRESH_PROBE_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return 0;
    }
    let (sender, receiver) = std::sync::mpsc::channel::<Option<i32>>();
    let spawned = std::thread::Builder::new()
        .name("screencast-refresh-probe".into())
        .spawn(move || {
            let millihz = {
                let _slot = RefreshProbeSlot;
                if wayland_session {
                    wayland::output_refresh_millihz()
                } else {
                    capture::output_refresh_millihz()
                }
            };
            // The receiver may already have timed out and gone; the value is then simply dropped.
            let _ = sender.send(millihz);
        });
    if spawned.is_err() {
        REFRESH_PROBE_IN_FLIGHT.store(false, Ordering::Release);
        return 0;
    }
    match receiver.recv_timeout(REFRESH_PROBE_TIMEOUT) {
        Ok(millihz) => millihz.map_or(0, screencast::refresh_hz_from_millihz),
        // Timed out, or the worker died before sending: unknown refresh.
        Err(_) => 0,
    }
}

/// Messages on the portal object: `ScreenCast` calls first, then Screenshot.
fn handle(
    message: &Message,
    screencast: &RefCell<screencast::Backend>,
    inhibit: &RefCell<portal_inhibit::Backend>,
    pump: &BusPump,
) -> MessageDisposition {
    // A `Start` reads the output's mode now, so the session paces against the current refresh and
    // a mode change applies to the next session. An unknown refresh stores 0 and paces at 60.
    // The read can block this loop for REFRESH_PROBE_TIMEOUT, so a `Start` that cannot open a stream
    // (no caller, wrong path, locked, or no consent source) skips it. See `Backend::start_may_open`.
    let is_start = message
        .interface()
        .is_some_and(|i| &*i == screencast::INTERFACE)
        && message.member().is_some_and(|m| &*m == "Start");
    if is_start && screencast.borrow().start_may_open(message) {
        let refresh_hz = current_output_refresh_hz();
        screencast.borrow_mut().set_output_refresh_hz(refresh_hz);
    }
    let screencast_answer = screencast.borrow_mut().answer(message);
    if let Some(screencast_answer) = screencast_answer {
        return screencast_reply(message, screencast_answer);
    }
    if let Some(settings_answer) = portal_settings::answer(message) {
        return settings_answer;
    }
    let inhibit_answer = inhibit.borrow_mut().answer(pump, message);
    if let Some(inhibit_answer) = inhibit_answer {
        return inhibit_answer;
    }
    let is_screenshot = message.interface().is_some_and(|i| &*i == INTERFACE)
        && message.member().is_some_and(|m| &*m == MEMBER);
    if !is_screenshot {
        return MessageDisposition::Unhandled;
    }
    let (response, uri) = match parse_request(&message.get_items()) {
        Ok(request) => answer(&request),
        Err(error) => {
            eprintln!("flamewm-screenshot portal: invalid call: {error}");
            (RESPONSE_OTHER, None)
        }
    };
    reply(message, response, uri.as_deref())
}

/// Messages on session object paths: `Session.Close` for a handle this backend minted.
fn handle_session(
    message: &Message,
    screencast: &RefCell<screencast::Backend>,
    inhibit: &RefCell<portal_inhibit::Backend>,
    pump: &BusPump,
) -> MessageDisposition {
    // Not a reply-owing call: a `NameOwnerChanged` for a vanished caller ends its sessions.
    inhibit.borrow_mut().observe_signal(pump, message);
    let inhibit_answer = inhibit.borrow_mut().answer(pump, message);
    if let Some(inhibit_answer) = inhibit_answer {
        return inhibit_answer;
    }
    screencast.borrow_mut().observe_signal(message);
    let screencast_answer = screencast.borrow_mut().answer(message);
    match screencast_answer {
        Some(screencast_answer) => screencast_reply(message, screencast_answer),
        None => MessageDisposition::Unhandled,
    }
}

/// Turns one `ScreenCast` answer into its reply. Refusals are response 2 with no results.
fn screencast_reply(message: &Message, answer: screencast::Answer) -> MessageDisposition {
    use screencast::Answer;
    match answer {
        Answer::Created(session) => reply_entries(
            message,
            RESPONSE_SUCCESS,
            vec![("session_handle", MessageItem::Str(session))],
        ),
        Answer::Ok => reply_entries(message, RESPONSE_SUCCESS, Vec::new()),
        Answer::Refused => reply_entries(message, RESPONSE_OTHER, Vec::new()),
        // `Session.Close` returns nothing: an empty method return.
        Answer::Closed => MessageDisposition::Reply(message.method_return()),
        Answer::Error { name, text } => error_reply(message, name, text),
    }
}

/// A bus error reply. A reply-less call gets no reply, as the bus requires.
pub(crate) fn error_reply(message: &Message, name: &str, text: &str) -> MessageDisposition {
    if message.get_no_reply() {
        return MessageDisposition::Handled;
    }
    // An interior NUL would make the text unsendable; drop it so the caller still gets an error
    // reply instead of waiting out its bus timeout.
    let text = CString::new(text.replace('\0', "")).unwrap_or_default();
    MessageDisposition::Reply(message.error(&name.into(), &text))
}

fn reply_entries(
    message: &Message,
    response: u32,
    entries: Vec<(&str, MessageItem)>,
) -> MessageDisposition {
    match reply_dict(response, entries) {
        Ok(items) => {
            let mut reply = message.method_return();
            reply.append_items(&items);
            MessageDisposition::Reply(reply)
        }
        Err(error) => {
            eprintln!("flamewm-screenshot portal: reply: {error}");
            MessageDisposition::Unhandled
        }
    }
}

/// Builds the method return `(response, results)` for one call.
fn reply(message: &Message, response: u32, uri: Option<&str>) -> MessageDisposition {
    match reply_items(response, uri) {
        Ok(items) => {
            let mut reply = message.method_return();
            reply.append_items(&items);
            MessageDisposition::Reply(reply)
        }
        Err(error) => {
            eprintln!("flamewm-screenshot portal: reply: {error}");
            MessageDisposition::Unhandled
        }
    }
}

/// Dispatches the portal calls queued on `pump`; the caller owns the wait loop.
fn dispatch(
    pump: &BusPump,
    screencast: &RefCell<screencast::Backend>,
    inhibit: &RefCell<portal_inhibit::Backend>,
) -> Result<usize, String> {
    pump.on_ready_with_object_path(
        OBJECT_PATH,
        |message| handle(message, screencast, inhibit, pump),
        |message| handle_session(message, screencast, inhibit, pump),
    )
    .map_err(|e| e.to_string())
}

/// Blocks on the bus fd until libdbus has work, for at most `timeout`.
fn wait_for_bus(pump: &BusPump, timeout: Duration) -> Result<(), String> {
    pump.wait_ready(timeout).map_err(|e| e.to_string())
}

/// The wait before one poll: the given deadline, or libdbus's unbounded wait when there is none.
/// The serve loop passes no deadline while idle with the settings file watched. Pure: `now`
/// is a parameter.
fn poll_timeout(deadline: Option<Instant>, now: Instant) -> Duration {
    deadline.map_or(WAIT_UNTIL_ACTIVITY, |deadline| {
        deadline.saturating_duration_since(now)
    })
}

/// The earlier of the screencast expiry and the timed settings check, so the loop wakes for whichever
/// is due.
fn next_wake(expiry: Option<Instant>, settings_check: Instant) -> Instant {
    expiry.map_or(settings_check, |expiry| expiry.min(settings_check))
}

/// Adds the `NameOwnerChanged` match rule so vanished callers reach `handle_session`. Mirrors
/// `flamewm-control-dbus` `add_match_rule`.
fn watch_owner_changes(pump: &BusPump) -> Result<(), String> {
    let call = Message::new_method_call(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "AddMatch",
    )
    .map_err(|error| error.clone())?
    .append1(screencast::OWNER_WATCH_RULE);
    pump.send_with_reply(call, Duration::from_secs(5))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Serves the backend until the bus connection fails.
pub fn serve() -> Result<(), String> {
    let pump = BusPump::connect(BusKind::Session).map_err(|e| e.to_string())?;
    pump.own_name(BUS_NAME).map_err(|e| e.to_string())?;
    watch_owner_changes(&pump)?;
    let screencast = RefCell::new(screencast::Backend::new());
    let inhibit = RefCell::new(portal_inhibit::Backend::default());
    let mut scheme_watch = portal_settings::ColorSchemeWatch::new(Instant::now());
    // `own_name` may leave activation calls in libdbus's queue with a quiet fd; drain them once.
    while dispatch(&pump, &screencast, &inhibit)? > 0 {}
    loop {
        let now = Instant::now();
        let expiry = screencast
            .borrow()
            .next_expiry()
            .map(|expiry| expiry.min(now + LIVE_SESSION_TICK));
        let deadline = scheme_watch
            .next_check()
            .map_or(expiry, |check| Some(next_wake(expiry, check)));
        if let Some(settings) = scheme_watch.fd() {
            let timeout = deadline.map(|at| at.saturating_duration_since(now));
            pump.wait_ready_or(settings, timeout)
                .map_err(|e| e.to_string())?;
        } else {
            wait_for_bus(&pump, poll_timeout(deadline, now))?;
        }
        // The next wait may be unbounded, so no received message may stay queued.
        while dispatch(&pump, &screencast, &inhibit)? > 0 {}
        // A wake with no call is the armed expiry: end idle sessions and their streams.
        screencast.borrow_mut().sweep(Instant::now());
        // Settings are checked on every wake; the watch acts only on a file event or a due timer.
        scheme_watch.tick(&pump, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_dbus_reactor::Path as DbusPath;
    use std::sync::mpsc;

    fn options(entries: Vec<(&str, MessageItem)>) -> MessageItem {
        let v = entries
            .into_iter()
            .map(|(k, value)| {
                (
                    MessageItem::Str(k.into()),
                    MessageItem::Variant(Box::new(value)),
                )
            })
            .collect();
        MessageItem::Dict(dict_of(v, "s", "v"))
    }

    fn dict_of(v: Vec<(MessageItem, MessageItem)>, k: &str, val: &str) -> MessageItemDict {
        MessageItemDict::new(v, signature(k).unwrap(), signature(val).unwrap()).unwrap()
    }

    fn call(options: MessageItem) -> Vec<MessageItem> {
        vec![
            MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/x")),
            MessageItem::Str("org.example.App".into()),
            MessageItem::Str(String::new()),
            options,
        ]
    }

    fn dbus_path(p: &str) -> DbusPath<'static> {
        DbusPath::new(p.to_owned()).unwrap()
    }

    #[test]
    fn missing_interactive_option_means_non_interactive() {
        let request = parse_request(&call(options(vec![]))).unwrap();
        assert_eq!(request, Request { interactive: false });
    }

    #[test]
    fn interactive_true_is_parsed_for_refusal() {
        let request = parse_request(&call(options(vec![(
            "interactive",
            MessageItem::Bool(true),
        )])))
        .unwrap();
        assert!(request.interactive);
    }

    #[test]
    fn doubly_wrapped_interactive_flag_is_read() {
        let inner = MessageItem::Variant(Box::new(MessageItem::Bool(true)));
        let entry = (
            MessageItem::Str("interactive".into()),
            MessageItem::Variant(Box::new(inner)),
        );
        let dict = MessageItem::Dict(dict_of(vec![entry], "s", "v"));
        assert!(parse_request(&call(dict)).unwrap().interactive);
    }

    #[test]
    fn malformed_calls_are_rejected() {
        assert!(parse_request(&call(options(vec![]))[..3]).is_err());
        let mut bad_handle = call(options(vec![]));
        bad_handle[0] = MessageItem::Str("x".into());
        assert!(parse_request(&bad_handle).is_err());
        let bad_flag = call(options(vec![(
            "interactive",
            MessageItem::Str("yes".into()),
        )]));
        assert!(parse_request(&bad_flag).is_err());
        let mut not_dict = call(options(vec![]));
        not_dict[3] = MessageItem::Bool(false);
        assert!(parse_request(&not_dict).is_err());
    }

    #[test]
    fn success_reply_carries_response_zero_and_uri() {
        let items = reply_items(RESPONSE_SUCCESS, Some("file:///tmp/a.png")).unwrap();
        assert_eq!(items[0], MessageItem::UInt32(0));
        let MessageItem::Dict(results) = &items[1] else {
            panic!("results must be a dictionary");
        };
        let entries = results.clone().into_vec();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, MessageItem::Str("uri".into()));
        assert_eq!(
            entries[0].1,
            MessageItem::Variant(Box::new(MessageItem::Str("file:///tmp/a.png".into())))
        );
    }

    #[test]
    fn non_interactive_capture_is_refused_without_consent_source() {
        let (response, uri) = answer(&Request { interactive: false });
        assert_eq!(response, RESPONSE_OTHER);
        assert_eq!(uri, None);
    }

    #[test]
    fn failure_reply_has_empty_results() {
        let items = reply_items(RESPONSE_OTHER, None).unwrap();
        assert_eq!(items[0], MessageItem::UInt32(2));
        let MessageItem::Dict(results) = &items[1] else {
            panic!("results must be a dictionary");
        };
        assert_eq!(results.clone().into_vec(), []);
    }

    #[test]
    fn file_uri_escapes_spaces_and_keeps_slashes() {
        let uri = file_uri(Path::new("/home/a b/Pictures/x%y.png"));
        assert_eq!(uri, "file:///home/a%20b/Pictures/x%25y.png");
    }

    fn available(portal: bool, screencopy: bool, x11: bool) -> Availability {
        Availability {
            portal,
            screencopy,
            x11,
        }
    }

    #[test]
    fn choose_chain_uses_full_priority_order_when_all_available() {
        assert_eq!(
            choose_chain(available(true, true, true)),
            vec![Backend::Portal, Backend::Screencopy, Backend::X11]
        );
    }

    #[test]
    fn choose_chain_skips_unavailable_portal() {
        assert_eq!(
            choose_chain(available(false, true, true)),
            vec![Backend::Screencopy, Backend::X11]
        );
    }

    #[test]
    fn choose_chain_skips_unavailable_screencopy() {
        assert_eq!(
            choose_chain(available(true, false, true)),
            vec![Backend::Portal, Backend::X11]
        );
    }

    #[test]
    fn choose_chain_keeps_only_x11_when_others_unavailable() {
        assert_eq!(
            choose_chain(available(false, false, true)),
            vec![Backend::X11]
        );
    }

    #[test]
    fn choose_chain_is_empty_when_nothing_is_available() {
        assert_eq!(choose_chain(available(false, false, false)).len(), 0);
    }

    #[test]
    fn choose_chain_order_is_portal_then_screencopy_then_x11() {
        for chain in [
            choose_chain(available(true, true, true)),
            choose_chain(available(true, false, true)),
            choose_chain(available(false, true, true)),
            choose_chain(available(false, false, true)),
        ] {
            for pair in chain.windows(2) {
                assert!(
                    matches!(
                        (pair[0], pair[1]),
                        (Backend::Portal, Backend::Screencopy | Backend::X11)
                            | (Backend::Screencopy, Backend::X11)
                    ),
                    "{chain:?} is out of order"
                );
            }
        }
    }

    #[test]
    fn choose_chain_is_pure() {
        let input = available(true, true, false);
        assert_eq!(choose_chain(input), choose_chain(input));
    }

    #[test]
    fn backend_names_are_stable() {
        assert_eq!(Backend::Portal.as_str(), "portal");
        assert_eq!(Backend::Screencopy.as_str(), "screencopy");
        assert_eq!(Backend::X11.as_str(), "x11");
    }

    #[test]
    fn report_attempts_renders_one_line_with_every_backend() {
        let report = report_attempts(&[
            (
                Backend::Portal,
                Err("unavailable (no portal client)".into()),
            ),
            (Backend::Screencopy, Ok(())),
            (Backend::X11, Err("skipped".into())),
        ]);
        assert_eq!(
            report,
            "portal: unavailable (no portal client); screencopy: ok; x11: skipped"
        );
        assert!(!report.contains('\n'));
    }

    /// Private `dbus-daemon` started for one test; killed on drop.
    struct Daemon {
        child: std::process::Child,
        address: String,
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Starts a private session-style `dbus-daemon`, or `None` when it is unavailable (test skips).
    fn start_daemon(dir: &Path) -> Option<Daemon> {
        use std::io::BufRead as _;
        std::fs::create_dir_all(dir).ok()?;
        let child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .arg(format!("--address=unix:tmpdir={}", dir.display()))
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let mut daemon = Daemon {
            child,
            address: String::new(),
        };
        let mut line = String::new();
        let stdout = daemon.child.stdout.take()?;
        std::io::BufReader::new(stdout).read_line(&mut line).ok()?;
        daemon.address = line.trim().to_owned();
        (!daemon.address.is_empty()).then_some(daemon)
    }

    /// Owns `BUS_NAME` on the private bus and dispatches portal calls until `stop` fires.
    fn run_backend(
        address: &str,
        ready: &mpsc::Sender<()>,
        stop: &mpsc::Receiver<()>,
    ) -> Result<(), String> {
        let pump = BusPump::connect_address(address).map_err(|e| e.to_string())?;
        pump.own_name(BUS_NAME).map_err(|e| e.to_string())?;
        let screencast = RefCell::new(screencast::Backend::new());
        let inhibit = RefCell::new(portal_inhibit::Backend::default());
        dispatch(&pump, &screencast, &inhibit)?;
        let _ = ready.send(());
        loop {
            let timeout = poll_timeout(screencast.borrow().next_expiry(), Instant::now());
            wait_for_bus(&pump, timeout)?;
            dispatch(&pump, &screencast, &inhibit)?;
            screencast.borrow_mut().sweep(Instant::now());
            if stop.try_recv().is_ok() {
                return Ok(());
            }
        }
    }

    /// Same loop as `run_backend`, but reports every bus wake so a test can prove idle is silent.
    fn counting_backend(
        address: String,
        ready: mpsc::Sender<()>,
        wake: mpsc::Sender<()>,
        stop: mpsc::Receiver<()>,
    ) -> Result<(), String> {
        let pump = BusPump::connect_address(&address).map_err(|e| e.to_string())?;
        pump.own_name(BUS_NAME).map_err(|e| e.to_string())?;
        let screencast = RefCell::new(screencast::Backend::new());
        let inhibit = RefCell::new(portal_inhibit::Backend::default());
        dispatch(&pump, &screencast, &inhibit)?;
        let _ = ready.send(());
        loop {
            let timeout = poll_timeout(screencast.borrow().next_expiry(), Instant::now());
            wait_for_bus(&pump, timeout)?;
            let _ = wake.send(());
            dispatch(&pump, &screencast, &inhibit)?;
            screencast.borrow_mut().sweep(Instant::now());
            if stop.try_recv().is_ok() {
                return Ok(());
            }
        }
    }

    /// One method call to the backend; `Err` carries a D-Bus error reply or a transport failure.
    fn bus_call(
        client: &BusPump,
        interface: &str,
        member: &str,
        args: &[MessageItem],
    ) -> Result<Vec<MessageItem>, String> {
        let mut message = Message::new_method_call(BUS_NAME, OBJECT_PATH, interface, member)?;
        message.append_items(args);
        let reply = client
            .send_with_reply(message, Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        Ok(reply.get_items())
    }

    fn is_empty_results(item: &MessageItem) -> bool {
        matches!(item, MessageItem::Dict(dict) if dict.clone().into_vec().is_empty())
    }

    /// The string under `key` in a results dictionary, unwrapping any variant layers.
    fn results_str(item: &MessageItem, key: &str) -> Option<String> {
        let MessageItem::Dict(dict) = item else {
            return None;
        };
        dict.clone()
            .into_vec()
            .into_iter()
            .find_map(|(name, value)| {
                let (MessageItem::Str(name), MessageItem::Variant(value)) = (name, value) else {
                    return None;
                };
                if name != key {
                    return None;
                }
                let mut inner = *value;
                while let MessageItem::Variant(next) = inner {
                    inner = *next;
                }
                match inner {
                    MessageItem::Str(text) => Some(text),
                    _ => None,
                }
            })
    }

    #[test]
    fn screencast_and_interactive_screenshot_calls_are_refused_over_the_bus() {
        let dir = std::env::temp_dir().join(format!("flamewm-portal-e2e-{}", std::process::id()));
        let Some(daemon) = start_daemon(&dir) else {
            eprintln!("skipped: dbus-daemon unavailable");
            return;
        };
        let (ready_tx, ready_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        let address = daemon.address.clone();
        let backend = std::thread::spawn(move || run_backend(&address, &ready_tx, &stop_rx));
        ready_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("backend owns the name");
        let client = BusPump::connect_address(&daemon.address).expect("client connects");

        let handle =
            MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/x"));
        let app = MessageItem::Str("org.example.App".into());
        let sc_iface = screencast::INTERFACE;

        // CreateSession mints the session handle; the owner's SelectSources is accepted on it.
        let created = bus_call(
            &client,
            sc_iface,
            "CreateSession",
            &[handle.clone(), app.clone(), options(vec![])],
        )
        .expect("CreateSession");
        assert_eq!(created[0], MessageItem::UInt32(RESPONSE_SUCCESS));
        let session = results_str(&created[1], "session_handle").expect("session_handle");
        assert!(session.starts_with("/org/freedesktop/portal/desktop/session/flamewm/"));
        let session = MessageItem::ObjectPath(dbus_path(&session));
        let selected = bus_call(
            &client,
            sc_iface,
            "SelectSources",
            &[
                handle.clone(),
                session.clone(),
                app.clone(),
                options(vec![]),
            ],
        )
        .expect("SelectSources");
        assert_eq!(selected[0], MessageItem::UInt32(RESPONSE_SUCCESS));

        // Start is refused (no stream owner) with no streams, never a timeout.
        let start_args = [
            handle.clone(),
            session.clone(),
            app.clone(),
            MessageItem::Str(String::new()),
            options(vec![]),
        ];
        let started = bus_call(&client, sc_iface, "Start", &start_args).expect("Start");
        assert_eq!(started[0], MessageItem::UInt32(RESPONSE_OTHER));
        assert!(is_empty_results(&started[1]), "Start must carry no streams");

        // A second caller cannot select on the owner's session: response 2, nothing changes.
        let stranger = BusPump::connect_address(&daemon.address).expect("second client");
        let foreign = bus_call(
            &stranger,
            sc_iface,
            "SelectSources",
            &[
                handle.clone(),
                session.clone(),
                app.clone(),
                options(vec![]),
            ],
        )
        .expect("foreign SelectSources");
        assert_eq!(foreign[0], MessageItem::UInt32(RESPONSE_OTHER));

        // Interactive Screenshot is refused with response 2 before any capture is attempted.
        let interactive = vec![
            handle.clone(),
            app.clone(),
            MessageItem::Str(String::new()),
            options(vec![("interactive", MessageItem::Bool(true))]),
        ];
        let items = bus_call(&client, INTERFACE, MEMBER, &interactive).expect("Screenshot");
        assert_eq!(items[0], MessageItem::UInt32(RESPONSE_OTHER));

        // A ScreenCast member FlameWM does not serve gets a bus error, not a silent drop.
        assert!(bus_call(&client, sc_iface, "OpenPipeWireRemote", &[]).is_err());

        let _ = stop_tx.send(());
        // The backend now blocks on the bus fd; a final call wakes it so it can observe `stop`.
        let _ = bus_call(&client, "org.freedesktop.DBus.Peer", "Ping", &[]);
        backend
            .join()
            .expect("backend thread")
            .expect("backend ran");
    }

    /// The sentinel must reach libdbus as -1, its unbounded wait, rather than a periodic tick.
    #[test]
    fn idle_wait_uses_libdbus_unbounded_timeout() {
        assert_eq!(WAIT_UNTIL_ACTIVITY.as_millis() as i32, -1);
    }

    #[test]
    fn poll_timeout_is_unbounded_without_a_deadline_and_clamped_with_one() {
        let now = Instant::now();
        assert_eq!(poll_timeout(None, now), WAIT_UNTIL_ACTIVITY);
        assert_eq!(
            poll_timeout(Some(now + Duration::from_secs(3)), now),
            Duration::from_secs(3)
        );
        // A deadline already passed polls immediately instead of underflowing.
        assert_eq!(
            poll_timeout(Some(now), now + Duration::from_secs(1)),
            Duration::ZERO
        );
    }

    #[test]
    fn next_wake_takes_the_earlier_of_the_expiry_and_the_settings_check() {
        let now = Instant::now();
        let check = now + Duration::from_secs(1);
        assert_eq!(next_wake(None, check), check);
        assert_eq!(next_wake(Some(now + Duration::from_secs(9)), check), check);
        assert_eq!(
            next_wake(Some(now + Duration::from_millis(200)), check),
            now + Duration::from_millis(200)
        );
    }

    /// No messages means no wakeups; the first real bus activity wakes the loop and a prompt is
    /// answered with response 2 before the loop parks again.
    #[test]
    fn no_message_idle_is_silent_and_prompt_is_refused() {
        let dir = std::env::temp_dir().join(format!("flamewm-portal-idle-{}", std::process::id()));
        let Some(daemon) = start_daemon(&dir) else {
            eprintln!("skipped: dbus-daemon unavailable");
            return;
        };
        let (ready_tx, ready_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        let (wake_tx, wake_rx) = mpsc::channel();
        let address = daemon.address.clone();
        let backend =
            std::thread::spawn(move || counting_backend(address, ready_tx, wake_tx, stop_rx));
        ready_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("backend owns the name");
        let client = BusPump::connect_address(&daemon.address).expect("client connects");

        // Prime the loop and drain that wake before measuring idle, so name-acquired traffic from
        // `own_name` cannot be mistaken for a periodic wakeup.
        bus_call(&client, "org.freedesktop.DBus.Peer", "Ping", &[]).expect("prime");
        while wake_rx.try_recv().is_ok() {}

        assert!(
            wake_rx.recv_timeout(Duration::from_millis(750)).is_err(),
            "an idle bus must not wake the serve loop"
        );

        let prompt = vec![
            MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/y")),
            MessageItem::Str("org.example.App".into()),
            MessageItem::Str(String::new()),
            options(vec![("interactive", MessageItem::Bool(true))]),
        ];
        let items = bus_call(&client, INTERFACE, MEMBER, &prompt).expect("prompt");
        assert_eq!(items[0], MessageItem::UInt32(RESPONSE_OTHER));
        assert!(is_empty_results(&items[1]));
        assert!(
            wake_rx.recv_timeout(Duration::from_secs(1)).is_ok(),
            "a prompt must wake the loop"
        );

        let _ = stop_tx.send(());
        let _ = bus_call(&client, "org.freedesktop.DBus.Peer", "Ping", &[]);
        backend
            .join()
            .expect("backend thread")
            .expect("backend ran");
    }
}
