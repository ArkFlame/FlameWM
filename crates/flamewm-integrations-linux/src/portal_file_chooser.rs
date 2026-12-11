//! Blocking XDG portal `FileChooser` provider for one local wallpaper file.
//!
//! The Settings worker owns the blocking boundary.  The provider uses the
//! existing libdbus pump and does not create a second async runtime or shell
//! fallback.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::network_manager::{item_string, item_strings, item_u32, unwrap_variant};
use dbus::Message;
use dbus::arg::messageitem::{MessageItem, MessageItemArray};
use dbus::strings::Signature;
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_dbus_reactor::{BusKind, BusPump, MessageDisposition};
use flamewm_image_core::ImageSourceFormat;
use flamewm_integrations_core::dispatcher::MAX_DISPATCH_PER_TURN;

pub const PORTAL_SERVICE: &str = "org.freedesktop.portal.Desktop";
pub const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
pub const FILE_CHOOSER_INTERFACE: &str = "org.freedesktop.portal.FileChooser";
pub const REQUEST_INTERFACE: &str = "org.freedesktop.portal.Request";
pub const OPEN_FILE: &str = "OpenFile";
pub const RESPONSE: &str = "Response";
pub const WALLPAPER_TITLE: &str = "Choose Wallpaper";
pub const THEME_SOURCE_TITLE: &str = "Choose Theme";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);
/// Shown at the trigger point when no desktop portal is installed to answer the chooser.
pub const PORTAL_ABSENT_MESSAGE: &str =
    "File chooser unavailable: install xdg-desktop-portal to choose wallpapers and theme files.";

static NEXT_HANDLE_TOKEN: AtomicU64 = AtomicU64::new(1);
static PORTAL_ABSENT_RECORDED: AtomicBool = AtomicBool::new(false);
const PORTAL_ABSENT_EVENT: flamewm_debug::DebugEventId =
    flamewm_debug::DebugEventId("portal.absent");

/// One diagnostic record per process, then a clear error the caller can show at the trigger point.
fn portal_absent() -> FlameError {
    if !PORTAL_ABSENT_RECORDED.swap(true, Ordering::Relaxed) {
        flamewm_debug::emit(PORTAL_ABSENT_EVENT, Duration::from_secs(1), || {
            "portal FileChooser skipped: xdg-desktop-portal is not available".to_owned()
        });
    }
    FlameError::unavailable(PORTAL_ABSENT_MESSAGE)
}

/// Only a missing portal service is skipped; other D-Bus failures keep their original cause.
fn is_portal_absent(error: &FlameError) -> bool {
    error.message.contains("ServiceUnknown") && error.message.contains(PORTAL_SERVICE)
}

/// Bounded wait for a portal that is still starting, replacing the blind 20/40/80 ms retries.
const PORTAL_START_TIMEOUT: Duration = Duration::from_millis(250);

const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_INTERFACE: &str = "org.freedesktop.DBus";
const NAME_OWNER_CHANGED: &str = "NameOwnerChanged";

/// What to do after `OpenFile` reported the portal service missing. Only a portal that was
/// already known to have no owner gets a bounded `NameOwnerChanged` wait; every other case fails
/// with the clear message at once instead of sleeping through a retry ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AbsentAction {
    WaitForOwner,
    Fail,
}

fn absent_action(owner: Option<bool>) -> AbsentAction {
    if owner == Some(false) {
        AbsentAction::WaitForOwner
    } else {
        AbsentAction::Fail
    }
}

/// One step of the bounded owner wait: proceed when the name appeared, give up at the deadline,
/// otherwise keep waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerWait {
    Proceed,
    Wait,
    GiveUp,
}

fn owner_wait(appeared: bool, remaining: Duration) -> OwnerWait {
    if appeared {
        OwnerWait::Proceed
    } else if remaining.is_zero() {
        OwnerWait::GiveUp
    } else {
        OwnerWait::Wait
    }
}

/// A `NameOwnerChanged` body counts only when it names the portal and carries a new owner; a
/// release (empty new owner) keeps the wait alive.
fn portal_owner_appeared(items: &[MessageItem]) -> bool {
    let [MessageItem::Str(name), _, MessageItem::Str(new_owner)] = items else {
        return false;
    };
    name.as_str() == PORTAL_SERVICE && !new_owner.is_empty()
}

fn is_portal_owner_changed(message: &Message) -> bool {
    message.msg_type() == dbus::MessageType::Signal
        && message
            .interface()
            .is_some_and(|value| value == DBUS_INTERFACE)
        && message
            .member()
            .is_some_and(|value| value == NAME_OWNER_CHANGED)
        && portal_owner_appeared(&message.get_items())
}

/// Parses the boolean `NameHasOwner` reply.
fn owner_from_reply(items: &[MessageItem]) -> FlameResult<bool> {
    match items {
        [MessageItem::Bool(has_owner)] => Ok(*has_owner),
        _ => Err(FlameError::invalid(
            "D-Bus NameHasOwner reply is not a boolean",
        )),
    }
}

/// One-session-bus `FileChooser` provider. Calls intentionally block the caller;
/// Settings must invoke this provider from its worker boundary.
pub struct PortalFileChooser {
    pump: BusPump,
    timeout: Duration,
}

impl PortalFileChooser {
    /// Connects to the session bus used by the desktop portal.
    pub fn connect() -> FlameResult<Self> {
        Self::connect_with_timeout(DEFAULT_TIMEOUT)
    }

    /// Connects with a bounded response wait, primarily for worker policy and tests.
    pub fn connect_with_timeout(timeout: Duration) -> FlameResult<Self> {
        Ok(Self {
            pump: BusPump::connect(BusKind::Session)?,
            timeout,
        })
    }

    /// Opens the portal's single-selection wallpaper chooser.
    pub fn choose_wallpaper(&self, parent_window: &str) -> FlameResult<Option<PathBuf>> {
        self.open_file(parent_window)
    }

    /// Performs one blocking `org.freedesktop.portal.FileChooser.OpenFile` call.
    pub fn open_file(&self, parent_window: &str) -> FlameResult<Option<PathBuf>> {
        self.open_request(
            parent_window,
            WALLPAPER_TITLE,
            "flamewm_wallpaper",
            wallpaper_options,
            file_uri_to_path,
        )
    }

    /// Opens the theme source chooser: one archive file, or one folder when `folder` is set.
    /// `Ok(None)` means the user cancelled.
    pub fn choose_theme_source(
        &self,
        parent_window: &str,
        folder: bool,
    ) -> FlameResult<Option<PathBuf>> {
        self.open_request(
            parent_window,
            THEME_SOURCE_TITLE,
            "flamewm_theme",
            |handle_token| theme_source_options(handle_token, folder),
            |uri| theme_source_uri_to_path(uri, folder),
        )
    }

    fn open_request<O, A>(
        &self,
        parent_window: &str,
        title: &str,
        token_prefix: &str,
        options: O,
        accept: A,
    ) -> FlameResult<Option<PathBuf>>
    where
        O: FnOnce(&str) -> FlameResult<MessageItem>,
        A: Fn(&str) -> FlameResult<PathBuf>,
    {
        validate_parent_window(parent_window)?;
        let handle_token = format!(
            "{token_prefix}_{}",
            NEXT_HANDLE_TOKEN.fetch_add(1, Ordering::Relaxed)
        );
        let expected_request_path = self.expected_request_path(&handle_token)?;
        let options = options(&handle_token)?;
        self.add_response_match(&expected_request_path)?;
        // Every AddMatch is paired with a RemoveMatch on every exit path; a leaked rule would
        // otherwise accumulate on the long-lived connection once per chooser call.
        let outcome = self.call_and_wait(
            parent_window,
            title,
            &options,
            &expected_request_path,
            &accept,
        );
        self.remove_response_match(&expected_request_path);
        outcome
    }

    fn call_and_wait<A>(
        &self,
        parent_window: &str,
        title: &str,
        options: &MessageItem,
        expected_request_path: &str,
        accept: &A,
    ) -> FlameResult<Option<PathBuf>>
    where
        A: Fn(&str) -> FlameResult<PathBuf>,
    {
        // One name-owner probe replaces the blind retries: only a portal already known to be
        // missing is waited for, and only within a bounded deadline.
        let owner = self.name_has_owner().ok();
        let reply = match self.call_open_file(parent_window, title, options) {
            Ok(reply) => reply,
            Err(error) if is_portal_absent(&error) => {
                let wait = absent_action(owner) == AbsentAction::WaitForOwner
                    && self.wait_for_portal_owner(PORTAL_START_TIMEOUT)?;
                if !wait {
                    return Err(portal_absent());
                }
                match self.call_open_file(parent_window, title, options) {
                    Ok(reply) => reply,
                    Err(error) if is_portal_absent(&error) => return Err(portal_absent()),
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        let request_path = one_object_path(&reply.get_items(), "portal OpenFile handle")?;
        if request_path == expected_request_path {
            return self.wait_for_response(&request_path, accept);
        }
        self.add_response_match(&request_path)?;
        let outcome = self.wait_for_response(&request_path, accept);
        self.remove_response_match(&request_path);
        outcome
    }

    fn expected_request_path(&self, handle_token: &str) -> FlameResult<String> {
        let sender = self
            .pump
            .unique_name()
            .ok_or_else(|| FlameError::unavailable("session D-Bus unique name is unavailable"))?;
        let sender = sender.strip_prefix(':').unwrap_or(sender).replace('.', "_");
        Ok(format!("{PORTAL_PATH}/request/{sender}/{handle_token}"))
    }

    /// One probe of the portal well-known name, used to decide between failing fast and a
    /// bounded wait after an absent-service reply.
    fn name_has_owner(&self) -> FlameResult<bool> {
        let call = method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "NameHasOwner")?
            .append1(PORTAL_SERVICE.to_owned());
        let reply = self.pump.send_with_reply(call, self.timeout)?;
        owner_from_reply(&reply.get_items())
    }

    fn call_open_file(
        &self,
        parent_window: &str,
        title: &str,
        options: &MessageItem,
    ) -> FlameResult<Message> {
        let call = method_call(
            PORTAL_SERVICE,
            PORTAL_PATH,
            FILE_CHOOSER_INTERFACE,
            OPEN_FILE,
        )?
        .append3(parent_window.to_owned(), title.to_owned(), options.clone());
        self.pump.send_with_reply(call, self.timeout)
    }

    /// Waits up to `timeout` for the portal name to gain an owner. The match is installed before
    /// the recheck, so an owner that appeared in between is not lost.
    fn wait_for_portal_owner(&self, timeout: Duration) -> FlameResult<bool> {
        let rule = format!(
            "type='signal',sender='{DBUS_SERVICE}',path='{DBUS_PATH}',interface='{DBUS_INTERFACE}',member='{NAME_OWNER_CHANGED}',arg0='{PORTAL_SERVICE}'"
        );
        let add_match =
            method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "AddMatch")?.append1(rule.clone());
        self.pump.send_with_reply(add_match, self.timeout)?;
        let outcome = self.wait_for_owner_signal(timeout);
        self.remove_match(&rule);
        outcome
    }

    fn wait_for_owner_signal(&self, timeout: Duration) -> FlameResult<bool> {
        if self.name_has_owner()? {
            return Ok(true);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let mut appeared = false;
            let visited = self.pump.on_ready(|message| {
                if is_portal_owner_changed(message) {
                    appeared = true;
                    MessageDisposition::Handled
                } else {
                    MessageDisposition::Unhandled
                }
            })?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            match owner_wait(appeared, remaining) {
                OwnerWait::Proceed => return Ok(true),
                OwnerWait::GiveUp => return Ok(false),
                OwnerWait::Wait => {}
            }
            // Same closed-peer rule as the response wait: a dead bus would spin until the deadline.
            if !self.pump.is_connected() {
                return Err(bus_closed_error());
            }
            if visited < MAX_DISPATCH_PER_TURN {
                self.pump.wait_ready(remaining)?;
            }
        }
    }

    fn add_response_match(&self, request_path: &str) -> FlameResult<()> {
        let add_match = method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "AddMatch")?
            .append1(response_match_rule(request_path));
        self.pump.send_with_reply(add_match, self.timeout)?;
        Ok(())
    }

    /// Best-effort `RemoveMatch` for a rule added by [`Self::add_response_match`]. A failure here
    /// cannot change the chooser result, so it is only dropped.
    fn remove_response_match(&self, request_path: &str) {
        self.remove_match(&response_match_rule(request_path));
    }

    fn remove_match(&self, rule: &str) {
        let Ok(remove_match) = method_call(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, "RemoveMatch")
        else {
            return;
        };
        let _ = self
            .pump
            .send_with_reply(remove_match.append1(rule.to_owned()), self.timeout);
    }

    fn wait_for_response<A>(&self, request_path: &str, accept: &A) -> FlameResult<Option<PathBuf>>
    where
        A: Fn(&str) -> FlameResult<PathBuf>,
    {
        let deadline = Instant::now() + self.timeout;
        loop {
            let mut result = None;
            let visited = self.pump.on_ready(|message| {
                if is_response_signal(message, request_path) {
                    result = Some(parse_response(message.get_items(), accept));
                    MessageDisposition::Handled
                } else {
                    MessageDisposition::Unhandled
                }
            })?;
            if let Some(result) = result {
                return result;
            }
            // A closed peer leaves the fd readable forever, so `wait_ready` would return at once on
            // every pass and spin until the deadline. Fail now instead.
            if !self.pump.is_connected() {
                return Err(bus_closed_error());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(FlameError::new(
                    ErrorCode::Timeout,
                    "portal FileChooser response timed out",
                ));
            }
            // A full dispatch budget may leave messages queued with no fd event pending, so
            // only block when the last turn drained the queue; otherwise loop again immediately.
            if visited < MAX_DISPATCH_PER_TURN {
                self.pump.wait_ready(deadline - now)?;
            }
        }
    }
}

/// One portal filter: a display name and its glob patterns.
type Filter = (&'static str, &'static [&'static str]);

const WALLPAPER_FILTERS: &[Filter] = &[
    ("PNG", &["*.png"]),
    ("WebP", &["*.webp"]),
    ("JPEG", &["*.jpg", "*.jpeg"]),
    ("GIF", &["*.gif"]),
    ("SVG", &["*.svg"]),
    ("PPM", &["*.ppm"]),
];
const THEME_ARCHIVE_FILTERS: &[Filter] = &[(
    "Theme archives",
    &["*.tar.gz", "*.tgz", "*.tar.xz", "*.txz"],
)];
const THEME_ARCHIVE_SUFFIXES: [&str; 4] = [".tar.gz", ".tgz", ".tar.xz", ".txz"];

fn wallpaper_options(handle_token: &str) -> FlameResult<MessageItem> {
    file_chooser_options(handle_token, false, WALLPAPER_FILTERS)
}

fn theme_source_options(handle_token: &str, folder: bool) -> FlameResult<MessageItem> {
    if folder {
        file_chooser_options(handle_token, true, &[])
    } else {
        file_chooser_options(handle_token, false, THEME_ARCHIVE_FILTERS)
    }
}

fn file_chooser_options(
    handle_token: &str,
    directory: bool,
    filters: &[Filter],
) -> FlameResult<MessageItem> {
    let filters = filters
        .iter()
        .map(|(name, patterns)| {
            let patterns = patterns
                .iter()
                .map(|pattern| {
                    MessageItem::Struct(vec![
                        MessageItem::UInt32(0),
                        MessageItem::Str((*pattern).to_owned()),
                    ])
                })
                .collect::<Vec<_>>();
            let patterns = array_item(patterns, "a(us)", "portal filter patterns")?;
            Ok(MessageItem::Struct(vec![
                MessageItem::Str((*name).to_owned()),
                patterns,
            ]))
        })
        .collect::<FlameResult<Vec<_>>>()?;
    let filters = array_item(filters, "a(sa(us))", "portal filters")?;
    MessageItem::from_dict(
        vec![
            ("multiple".to_owned(), MessageItem::Bool(false)),
            ("directory".to_owned(), MessageItem::Bool(directory)),
            ("modal".to_owned(), MessageItem::Bool(true)),
            (
                "handle_token".to_owned(),
                MessageItem::Str(handle_token.to_owned()),
            ),
            ("filters".to_owned(), filters),
        ]
        .into_iter()
        .map(Ok::<_, FlameError>),
    )
}

fn method_call(service: &str, path: &str, interface: &str, member: &str) -> FlameResult<Message> {
    Message::new_method_call(service, path, interface, member)
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))
}

fn signature(value: &'static str) -> FlameResult<Signature<'static>> {
    Signature::new(value)
        .map_err(|error| FlameError::invalid(format!("invalid D-Bus signature: {error}")))
}

/// Wrap items in a D-Bus array of `signature_value`; `what` names it in the invalid error.
fn array_item(
    items: Vec<MessageItem>,
    signature_value: &'static str,
    what: &str,
) -> FlameResult<MessageItem> {
    MessageItemArray::new(items, signature(signature_value)?)
        .map(MessageItem::Array)
        .map_err(|error| FlameError::invalid(format!("{what} are invalid: {error:?}")))
}

fn validate_parent_window(parent_window: &str) -> FlameResult<()> {
    if parent_window.contains('\0') {
        return Err(FlameError::invalid(
            "portal parent window contains a NUL byte",
        ));
    }
    Ok(())
}

/// Match rule shared by `AddMatch` and `RemoveMatch`, so the two always name the same rule.
fn response_match_rule(request_path: &str) -> String {
    format!(
        "type='signal',path='{request_path}',interface='{REQUEST_INTERFACE}',member='{RESPONSE}'"
    )
}

fn bus_closed_error() -> FlameError {
    FlameError::unavailable("session D-Bus closed while waiting for the portal FileChooser")
}

fn is_response_signal(message: &Message, request_path: &str) -> bool {
    message.msg_type() == dbus::MessageType::Signal
        && message.path().is_some_and(|value| value == request_path)
        && message
            .interface()
            .is_some_and(|value| value == REQUEST_INTERFACE)
        && message.member().is_some_and(|value| value == RESPONSE)
}

fn parse_response<A>(items: Vec<MessageItem>, accept: &A) -> FlameResult<Option<PathBuf>>
where
    A: Fn(&str) -> FlameResult<PathBuf>,
{
    if items.len() != 2 {
        return Err(FlameError::invalid(
            "portal FileChooser response has invalid arguments",
        ));
    }
    let response = item_u32(&items[0], "portal FileChooser response code")?;
    if response == 1 {
        return Ok(None);
    }
    if response != 0 {
        return Err(FlameError::new(
            ErrorCode::Unavailable,
            format!("portal FileChooser returned response code {response}"),
        ));
    }
    let MessageItem::Dict(results) = unwrap_variant(items[1].clone()) else {
        return Err(FlameError::invalid(
            "portal FileChooser results are not a dictionary",
        ));
    };
    let mut uris = None;
    for (key, value) in results.into_vec() {
        if item_string(&key, "portal FileChooser result key")? == "uris" {
            uris = Some(item_strings(
                &unwrap_variant(value),
                "portal FileChooser URIs",
            )?);
        }
    }
    let uris =
        uris.ok_or_else(|| FlameError::invalid("portal FileChooser response has no URI list"))?;
    if uris.len() != 1 {
        return Err(FlameError::invalid(
            "portal FileChooser returned a non-single selection",
        ));
    }
    accept(&uris[0]).map(Some)
}

/// Converts one local `file://` URI into a validated supported wallpaper path.
pub fn file_uri_to_path(uri: &str) -> FlameResult<PathBuf> {
    let path = local_file_uri_to_path(uri)?;
    if ImageSourceFormat::from_extension(&path).is_none() {
        return Err(FlameError::invalid(
            "portal file URI does not name a supported wallpaper format",
        ));
    }
    Ok(path)
}

/// Converts one local `file://` URI into a theme source path: a theme archive file,
/// or any absolute local directory when `folder` is set.
pub fn theme_source_uri_to_path(uri: &str, folder: bool) -> FlameResult<PathBuf> {
    let path = local_file_uri_to_path(uri)?;
    if !folder && !is_theme_archive(&path) {
        return Err(FlameError::invalid(
            "portal file URI does not name a supported theme archive",
        ));
    }
    Ok(path)
}

fn is_theme_archive(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|name| {
            THEME_ARCHIVE_SUFFIXES
                .iter()
                .any(|suffix| name.ends_with(suffix))
        })
}

/// Parses a local `file://` URI (optionally `localhost`) into an absolute path.
fn local_file_uri_to_path(uri: &str) -> FlameResult<PathBuf> {
    let rest = uri
        .strip_prefix("file://")
        .ok_or_else(|| FlameError::invalid("portal FileChooser returned a non-file URI"))?;
    let slash = rest
        .find('/')
        .ok_or_else(|| FlameError::invalid("portal file URI has no local path"))?;
    let authority = &rest[..slash];
    if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
        return Err(FlameError::invalid("portal file URI is not local"));
    }
    let decoded = percent_decode(&rest[slash..])?;
    if decoded.is_empty() || decoded.chars().any(char::is_control) {
        return Err(FlameError::invalid(
            "portal file URI contains an invalid path",
        ));
    }
    let path = PathBuf::from(decoded);
    if !path.is_absolute() {
        return Err(FlameError::invalid("portal file URI path is not absolute"));
    }
    Ok(path)
}

fn percent_decode(value: &str) -> FlameResult<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            decoded.push(bytes[index]);
            index += 1;
            continue;
        }
        if index + 2 >= bytes.len() {
            return Err(FlameError::invalid(
                "portal file URI has an incomplete percent escape",
            ));
        }
        let high = hex_value(bytes[index + 1])?;
        let low = hex_value(bytes[index + 2])?;
        decoded.push(high << 4 | low);
        index += 3;
    }
    String::from_utf8(decoded)
        .map_err(|_| FlameError::invalid("portal file URI is not valid UTF-8 after decoding"))
}

fn hex_value(value: u8) -> FlameResult<u8> {
    match value {
        b'0'..=b'9' => Ok(value - b'0'),
        b'a'..=b'f' => Ok(value - b'a' + 10),
        b'A'..=b'F' => Ok(value - b'A' + 10),
        _ => Err(FlameError::invalid(
            "portal file URI has an invalid percent escape",
        )),
    }
}

fn one_object_path(items: &[MessageItem], context: &str) -> FlameResult<String> {
    let [MessageItem::ObjectPath(value)] = items else {
        return Err(FlameError::invalid(context));
    };
    Ok(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    // REGRESSION: AddMatch and RemoveMatch must name the same rule, or the removal is a no-op and
    // every chooser call leaks one match rule on the connection.
    #[test]
    fn add_and_remove_name_the_same_response_rule() {
        let path = "/org/freedesktop/portal/desktop/request/1_2/flamewm_wallpaper_7";
        let rule = response_match_rule(path);
        assert_eq!(
            rule,
            format!(
                "type='signal',path='{path}',interface='org.freedesktop.portal.Request',member='Response'"
            )
        );
        assert_eq!(response_match_rule(path), rule);
    }

    #[test]
    fn closed_bus_is_reported_as_unavailable_not_a_timeout() {
        let error = bus_closed_error();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert!(error.message.contains("closed"));
    }

    #[test]
    fn missing_portal_maps_to_one_clear_message_and_keeps_other_errors() {
        let absent = FlameError::unavailable(format!(
            "D-Bus reply failed: org.freedesktop.DBus.Error.ServiceUnknown: The name {PORTAL_SERVICE} was not provided by any .service files"
        ));
        assert!(is_portal_absent(&absent));
        assert_eq!(
            portal_absent(),
            FlameError::unavailable(PORTAL_ABSENT_MESSAGE)
        );
        assert!(PORTAL_ABSENT_MESSAGE.contains("xdg-desktop-portal"));

        let timeout = FlameError::unavailable(
            "D-Bus reply failed: org.freedesktop.DBus.Error.Timeout: no reply".to_owned(),
        );
        assert!(!is_portal_absent(&timeout));
        let other_service = FlameError::unavailable(
            "D-Bus reply failed: org.freedesktop.DBus.Error.ServiceUnknown: The name org.example.Other was not provided"
                .to_owned(),
        );
        assert!(!is_portal_absent(&other_service));
    }

    #[test]
    fn absent_portal_waits_only_when_the_owner_probe_said_missing() {
        assert_eq!(absent_action(Some(false)), AbsentAction::WaitForOwner);
        assert_eq!(absent_action(Some(true)), AbsentAction::Fail);
        assert_eq!(absent_action(None), AbsentAction::Fail);
    }

    #[test]
    fn owner_wait_proceeds_gives_up_or_keeps_waiting() {
        assert_eq!(owner_wait(true, Duration::ZERO), OwnerWait::Proceed);
        assert_eq!(owner_wait(false, Duration::ZERO), OwnerWait::GiveUp);
        assert_eq!(owner_wait(false, Duration::from_millis(1)), OwnerWait::Wait);
    }

    #[test]
    fn name_owner_changed_counts_only_a_new_portal_owner() {
        let signal = |name: &str, old: &str, new: &str| {
            Message::new_signal(DBUS_PATH, DBUS_INTERFACE, NAME_OWNER_CHANGED)
                .expect("valid NameOwnerChanged")
                .append3(name.to_owned(), old.to_owned(), new.to_owned())
        };
        assert!(is_portal_owner_changed(&signal(PORTAL_SERVICE, "", ":1.7")));
        assert!(is_portal_owner_changed(&signal(
            PORTAL_SERVICE,
            ":1.2",
            ":1.7"
        )));
        assert!(!is_portal_owner_changed(&signal(
            PORTAL_SERVICE,
            ":1.7",
            ""
        )));
        assert!(!is_portal_owner_changed(&signal(
            "org.example.Other",
            "",
            ":1.7"
        )));
    }

    #[test]
    fn name_has_owner_reply_must_be_a_boolean() {
        assert_eq!(owner_from_reply(&[MessageItem::Bool(true)]), Ok(true));
        assert_eq!(owner_from_reply(&[MessageItem::Bool(false)]), Ok(false));
        assert!(owner_from_reply(&[]).is_err());
        assert!(owner_from_reply(&[MessageItem::UInt32(1)]).is_err());
    }

    #[test]
    fn wallpaper_uri_decodes_local_percent_escapes() {
        assert_eq!(
            file_uri_to_path("file:///tmp/wall%20paper.png")
                .expect("local wallpaper URI")
                .as_path(),
            Path::new("/tmp/wall paper.png")
        );
        assert_eq!(
            file_uri_to_path("file://localhost/tmp/wall.svg")
                .expect("localhost URI")
                .as_path(),
            Path::new("/tmp/wall.svg")
        );
    }

    #[test]
    fn wallpaper_uri_rejects_non_file_remote_and_unsupported_paths() {
        for uri in [
            "https://example.test/wall.png",
            "file://remote/tmp/wall.png",
            "file:///tmp/wall.bmp",
            "file:///tmp/wall%ZZ.png",
        ] {
            assert!(
                file_uri_to_path(uri).is_err(),
                "URI must be rejected: {uri}"
            );
        }
    }

    #[test]
    fn portal_options_are_single_selection_with_decoder_formats_only() {
        let MessageItem::Dict(options) = wallpaper_options("test_token").expect("portal options")
        else {
            panic!("portal options must be a dictionary");
        };
        let values = options.into_vec();
        assert!(values.iter().any(|(key, value)| {
            matches!(key, MessageItem::Str(name) if name == "multiple")
                && matches!(value.peel(), MessageItem::Bool(false))
        }));
        assert!(values.iter().any(|(key, value)| {
            matches!(key, MessageItem::Str(name) if name == "directory")
                && matches!(value.peel(), MessageItem::Bool(false))
        }));
        let serialized = format!("{values:?}");
        assert!(serialized.contains("*.png"));
        assert!(serialized.contains("*.svg"));
        assert!(serialized.contains("*.ppm"));
        assert!(serialized.contains("*.jpg"));
        assert!(serialized.contains("*.jpeg"));
        assert!(serialized.contains("*.webp"));
        assert!(!serialized.contains("*.bmp"));
    }

    #[test]
    fn cancelled_portal_response_is_none() {
        let results =
            MessageItem::from_dict(std::iter::empty::<Result<(String, MessageItem), FlameError>>())
                .expect("empty results");
        assert_eq!(
            parse_response(vec![MessageItem::UInt32(1), results], &file_uri_to_path),
            Ok(None)
        );
    }

    #[test]
    fn cancelled_theme_source_response_is_none_without_error() {
        for folder in [false, true] {
            let results = MessageItem::from_dict(std::iter::empty::<
                Result<(String, MessageItem), FlameError>,
            >())
            .expect("empty results");
            let accept = |uri: &str| theme_source_uri_to_path(uri, folder);
            assert_eq!(
                parse_response(vec![MessageItem::UInt32(1), results], &accept),
                Ok(None),
                "folder={folder}"
            );
        }
    }

    #[test]
    fn theme_source_uri_maps_archives_and_folders_to_local_paths() {
        assert_eq!(
            theme_source_uri_to_path("file:///home/u/My%20Theme.tar.gz", false)
                .expect("gz archive")
                .as_path(),
            Path::new("/home/u/My Theme.tar.gz")
        );
        for name in ["t.tgz", "t.tar.xz", "t.txz", "T.TAR.XZ"] {
            assert!(
                theme_source_uri_to_path(&format!("file:///x/{name}"), false).is_ok(),
                "archive must be accepted: {name}"
            );
        }
        assert_eq!(
            theme_source_uri_to_path("file://localhost/home/u/Papirus%20Dark", true)
                .expect("folder")
                .as_path(),
            Path::new("/home/u/Papirus Dark")
        );
        for (uri, folder) in [
            ("file:///x/theme.zip", false),
            ("file:///x/theme.tar", false),
            ("file:///x/theme.png", false),
            ("https://example.test/t.tgz", false),
            ("https://example.test/dir", true),
            ("file://remote/home/u/dir", true),
            ("file:///x/bad%ZZ.tgz", false),
        ] {
            assert!(
                theme_source_uri_to_path(uri, folder).is_err(),
                "URI must be rejected: {uri} folder={folder}"
            );
        }
    }

    #[test]
    fn theme_source_options_select_archive_filters_or_directory_mode() {
        let MessageItem::Dict(archive) =
            theme_source_options("tok", false).expect("archive options")
        else {
            panic!("archive options must be a dictionary");
        };
        let archive = format!("{:?}", archive.into_vec());
        assert!(archive.contains("*.tar.gz") && archive.contains("*.txz"));
        assert!(!archive.contains("*.png"));

        let MessageItem::Dict(folder) = theme_source_options("tok", true).expect("folder options")
        else {
            panic!("folder options must be a dictionary");
        };
        let folder = folder.into_vec();
        assert!(folder.iter().any(|(key, value)| {
            matches!(key, MessageItem::Str(name) if name == "directory")
                && matches!(value.peel(), MessageItem::Bool(true))
        }));
    }

    #[test]
    fn response_signal_matches_borrowed_path_interface_and_member() {
        let signal = Message::new_signal("/request/1", REQUEST_INTERFACE, RESPONSE)
            .expect("valid portal response signal");
        assert!(is_response_signal(&signal, "/request/1"));
        assert!(!is_response_signal(&signal, "/request/2"));

        let wrong_interface =
            Message::new_signal("/request/1", "org.example.Other", RESPONSE).expect("valid signal");
        assert!(!is_response_signal(&wrong_interface, "/request/1"));

        let wrong_member =
            Message::new_signal("/request/1", REQUEST_INTERFACE, "Other").expect("valid signal");
        assert!(!is_response_signal(&wrong_member, "/request/1"));
    }
}
