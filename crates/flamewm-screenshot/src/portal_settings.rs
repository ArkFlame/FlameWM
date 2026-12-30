//! `org.freedesktop.impl.portal.Settings` for the `org.freedesktop.appearance` namespace. It is served
//! on the bus name and object path that `portal.rs` already owns; `portal.rs` dispatches here.
//!
//! Only `color-scheme` is served. Its value is the effective appearance mode: a parsable
//! `FLAMEWM_APPEARANCE` wins, then the persisted `appearance` in the settings file, then the default.
//! That is the order the window manager uses ([`resolve_startup_appearance`]). The mode maps through
//! the session's own mapping ([`portal_color_scheme`]); System maps to the spec's "no preference" value.
//! The file is read on every call. [`ColorSchemeWatch`] watches it and emits `SettingChanged` when the
//! value changes, so a switch reaches open apps without a restart. Accent colour and contrast are not
//! served: a `Read` of them is refused with `NotFound`, and the frontend falls through to the next
//! backend. This backend never writes settings or GSettings state.

use std::ffi::CString;
use std::io::Read as _;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::path::Path;
use std::time::{Duration, Instant};

use flamewm_api::settings::AppearanceMode;
use flamewm_dbus_reactor::{
    BusPump, Message, MessageDisposition, MessageItem, MessageItemDict, Signature,
};
use flamewm_session_core::appearance::{portal_color_scheme, resolve_startup_appearance};
use rustix::fs::inotify;
use rustix::io::Errno;

use crate::portal::OBJECT_PATH;

pub const INTERFACE: &str = "org.freedesktop.impl.portal.Settings";
const APPEARANCE_NAMESPACE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME_KEY: &str = "color-scheme";
/// `org.freedesktop.appearance color-scheme`: 0 means the user has no preference.
const COLOR_SCHEME_NO_PREFERENCE: u32 = 0;
const NOT_FOUND: &str = "org.freedesktop.portal.Error.NotFound";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
/// The settings file is small; anything beyond this bound is not read.
const MAX_SETTINGS_BYTES: u64 = 256 * 1024;
/// The explicit appearance override the window manager also honours.
const APPEARANCE_ENV: &str = "FLAMEWM_APPEARANCE";
/// How often the settings file is checked for a mode switch when it cannot be watched (no config
/// directory yet, or a symlinked file whose target changes elsewhere).
const WATCH_INTERVAL: Duration = Duration::from_secs(1);

/// Answers a call on the Settings interface. `None` when the message is not one this backend serves.
#[must_use]
pub fn answer(message: &Message) -> Option<MessageDisposition> {
    if !message.interface().is_some_and(|i| &*i == INTERFACE) {
        return None;
    }
    let member = message.member()?;
    match &*member {
        "Read" => Some(read_reply(message)),
        "ReadAll" => Some(read_all_reply(message)),
        _ => None,
    }
}

/// `Read(s namespace, s key) -> v`.
fn read_reply(message: &Message) -> MessageDisposition {
    let items = message.get_items();
    let [MessageItem::Str(namespace), MessageItem::Str(key)] = items.as_slice() else {
        return error(
            message,
            INVALID_ARGS,
            "Read expects (namespace, key) strings",
        );
    };
    if namespace.as_str() != APPEARANCE_NAMESPACE || key.as_str() != COLOR_SCHEME_KEY {
        return error(message, NOT_FOUND, "setting is not served by FlameWM");
    }
    let mut reply = message.method_return();
    reply.append_items(&[MessageItem::Variant(Box::new(MessageItem::UInt32(
        color_scheme(),
    )))]);
    MessageDisposition::Reply(reply)
}

/// `ReadAll(as namespaces) -> a{sa{sv}}`. An empty filter asks for every namespace.
fn read_all_reply(message: &Message) -> MessageDisposition {
    let mut items = message.get_items();
    let patterns = match items.pop() {
        Some(MessageItem::Array(array)) if items.is_empty() => array
            .into_vec()
            .into_iter()
            .filter_map(|item| match item {
                MessageItem::Str(pattern) => Some(pattern),
                _ => None,
            })
            .collect::<Vec<String>>(),
        _ => {
            return error(
                message,
                INVALID_ARGS,
                "ReadAll expects an array of namespaces",
            );
        }
    };
    match read_all_entries(&patterns) {
        Ok(entries) => {
            let mut reply = message.method_return();
            reply.append_items(&[entries]);
            MessageDisposition::Reply(reply)
        }
        Err(text) => {
            eprintln!("flamewm-screenshot portal: settings reply: {text}");
            error(message, INVALID_ARGS, "settings reply could not be built")
        }
    }
}

/// The `a{sa{sv}}` body of `ReadAll`: only `org.freedesktop.appearance` can be served.
fn read_all_entries(patterns: &[String]) -> Result<MessageItem, String> {
    let mut entries = Vec::new();
    if namespace_wanted(patterns, APPEARANCE_NAMESPACE) {
        entries.push((
            MessageItem::Str(APPEARANCE_NAMESPACE.into()),
            color_scheme_dict()?,
        ));
    }
    MessageItemDict::new(entries, signature("s")?, signature("a{sv}")?)
        .map(MessageItem::Dict)
        .map_err(|error| format!("namespace dictionary: {error:?}"))
}

/// The `a{sv}` of one namespace, holding `color-scheme` as a `u` variant.
fn color_scheme_dict() -> Result<MessageItem, String> {
    let entry = (
        MessageItem::Str(COLOR_SCHEME_KEY.into()),
        MessageItem::Variant(Box::new(MessageItem::UInt32(color_scheme()))),
    );
    MessageItemDict::new(vec![entry], signature("s")?, signature("v")?)
        .map(MessageItem::Dict)
        .map_err(|error| format!("settings dictionary: {error:?}"))
}

/// True when `namespace` is named by the filter: an exact name, a trailing `*` prefix, or an empty filter.
fn namespace_wanted(patterns: &[String], namespace: &str) -> bool {
    patterns.is_empty()
        || patterns
            .iter()
            .any(|pattern| match pattern.strip_suffix('*') {
                Some(prefix) => namespace.starts_with(prefix),
                None => pattern.as_str() == namespace,
            })
}

/// The current `color-scheme` value: 1 dark, 2 light, 0 no preference.
fn color_scheme() -> u32 {
    portal_color_scheme(effective_mode()).unwrap_or(COLOR_SCHEME_NO_PREFERENCE)
}

/// The mode the window manager applies now: the explicit environment value, then the persisted
/// setting, then the default. With an explicit value set, the mode never changes, so no signal fires.
fn effective_mode() -> AppearanceMode {
    let explicit = std::env::var(APPEARANCE_ENV).ok();
    let (path, _) = flamewm_api::paths::settings_path();
    let persisted = read_bounded(&path).as_deref().and_then(appearance_in);
    resolve_startup_appearance(explicit.as_deref(), persisted)
}

/// Tracks `color-scheme` and emits `SettingChanged` when it moves. The session writes the mode to the
/// settings file without a bus signal, so the file is the only source of change. It is watched with
/// inotify, so an idle backend never wakes; a timer covers the cases a directory watch cannot see.
pub struct ColorSchemeWatch {
    events: Option<OwnedFd>,
    last: u32,
    next_check: Instant,
}

/// What the queued inotify events of one wake amount to.
enum Drained {
    Nothing,
    Changed,
    /// The watched directory went away, so the watch reports nothing further.
    Lost,
}

impl ColorSchemeWatch {
    #[must_use]
    pub fn new(now: Instant) -> Self {
        // The watch comes first, so a write between the two is not missed.
        Self {
            events: watch_settings_dir(),
            last: color_scheme(),
            next_check: now + WATCH_INTERVAL,
        }
    }

    /// The fd that turns readable on a settings change, or `None` while the timer is in use.
    #[must_use]
    pub fn fd(&self) -> Option<BorrowedFd<'_>> {
        Some(self.events.as_ref()?.as_fd())
    }

    /// The instant of the next timed check, or `None` while the file is watched.
    #[must_use]
    pub fn next_check(&self) -> Option<Instant> {
        self.events.is_none().then_some(self.next_check)
    }

    /// Checks the mode after a file event, or once the timer is due, and sends one `SettingChanged`
    /// per change. The new value is kept even when the send fails, so a lost signal is not repeated.
    pub fn tick(&mut self, pump: &BusPump, now: Instant) {
        if let Some(fd) = &self.events {
            match drain(fd) {
                Drained::Nothing => return,
                Drained::Changed => {}
                Drained::Lost => {
                    self.events = None;
                    self.next_check = now + WATCH_INTERVAL;
                }
            }
        } else {
            if now < self.next_check {
                return;
            }
            self.next_check = now + WATCH_INTERVAL;
            // Retried so a config directory created after start ends the timer. The read below
            // follows the new watch, so nothing is missed.
            self.events = watch_settings_dir();
        }
        let value = color_scheme();
        if value == self.last {
            return;
        }
        self.last = value;
        let sent = changed_signal(value).and_then(|signal| {
            pump.send(signal)
                .map(|_| ())
                .map_err(|error| error.to_string())
        });
        if let Err(text) = sent {
            eprintln!("flamewm-screenshot portal: SettingChanged not sent: {text}");
        }
    }
}

/// Watches the directory of the settings file, which also sees an atomic replace of the file.
fn watch_settings_dir() -> Option<OwnedFd> {
    let (path, _) = flamewm_api::paths::settings_path();
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return None;
    }
    let dir = path.parent()?;
    let fd = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).ok()?;
    let changes = inotify::WatchFlags::CLOSE_WRITE
        | inotify::WatchFlags::CREATE
        | inotify::WatchFlags::DELETE
        | inotify::WatchFlags::MOVED_FROM
        | inotify::WatchFlags::MOVED_TO
        | inotify::WatchFlags::DELETE_SELF
        | inotify::WatchFlags::MOVE_SELF;
    inotify::add_watch(&fd, dir, changes).ok()?;
    Some(fd)
}

/// Empties the event queue without blocking.
fn drain(fd: &OwnedFd) -> Drained {
    let mut buffer = [MaybeUninit::<u8>::uninit(); 1024];
    let mut reader = inotify::Reader::new(fd, &mut buffer);
    let mut drained = Drained::Nothing;
    loop {
        match reader.next() {
            Ok(event) => {
                let gone = inotify::ReadFlags::IGNORED | inotify::ReadFlags::MOVE_SELF;
                if event.events().intersects(gone) {
                    drained = Drained::Lost;
                } else if matches!(drained, Drained::Nothing) {
                    drained = Drained::Changed;
                }
            }
            Err(Errno::AGAIN) => return drained,
            Err(Errno::INTR) => {}
            Err(_) => return Drained::Lost,
        }
    }
}

/// `SettingChanged(s namespace, s key, v value)` on the portal object path, carrying `color-scheme`.
fn changed_signal(value: u32) -> Result<Message, String> {
    let mut signal = Message::new_signal(OBJECT_PATH, INTERFACE, "SettingChanged")?;
    signal.append_items(&[
        MessageItem::Str(APPEARANCE_NAMESPACE.into()),
        MessageItem::Str(COLOR_SCHEME_KEY.into()),
        MessageItem::Variant(Box::new(MessageItem::UInt32(value))),
    ]);
    Ok(signal)
}

/// Reads at most `MAX_SETTINGS_BYTES` of `path`. A missing, unreadable or non-UTF-8 file is `None`.
fn read_bounded(path: &Path) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_SETTINGS_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// The `appearance` value of the settings text. The file is flat `key=value` lines. A value this
/// build cannot read is skipped, so the scan finds nothing and the caller uses the default.
fn appearance_in(text: &str) -> Option<AppearanceMode> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        if key.trim() == "appearance" {
            AppearanceMode::parse(value)
        } else {
            None
        }
    })
}

fn signature(text: &str) -> Result<Signature<'static>, String> {
    Signature::new(text).map_err(|error| format!("signature {text}: {error}"))
}

/// A bus error reply. A reply-less call gets no reply, as the bus requires.
fn error(message: &Message, name: &str, text: &str) -> MessageDisposition {
    if message.get_no_reply() {
        return MessageDisposition::Handled;
    }
    let text = CString::new(text).unwrap_or_default();
    MessageDisposition::Reply(message.error(&name.into(), &text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_line_selects_the_mode() {
        assert_eq!(
            appearance_in("revision=2\nappearance=light\n"),
            Some(AppearanceMode::Light)
        );
        assert_eq!(
            appearance_in("appearanceStyle=inir\nappearance=system\n"),
            Some(AppearanceMode::System)
        );
        assert_eq!(appearance_in("appearance=neon\n"), None);
        assert_eq!(appearance_in("revision=2\n"), None);
    }

    #[test]
    fn setting_changed_carries_the_appearance_namespace_key_and_value() {
        let signal = changed_signal(2).expect("signal");
        assert_eq!(&*signal.member().expect("member"), "SettingChanged");
        assert!(matches!(
            signal.get_items().as_slice(),
            [MessageItem::Str(namespace), MessageItem::Str(key), MessageItem::Variant(value)]
                if namespace.as_str() == APPEARANCE_NAMESPACE
                    && key.as_str() == COLOR_SCHEME_KEY
                    && matches!(&**value, MessageItem::UInt32(2))
        ));
    }

    #[test]
    fn namespace_filter_matches_exact_names_prefixes_and_empty_filters() {
        let exact = [APPEARANCE_NAMESPACE.to_owned()];
        assert!(namespace_wanted(&[], APPEARANCE_NAMESPACE));
        assert!(namespace_wanted(&exact, APPEARANCE_NAMESPACE));
        assert!(namespace_wanted(
            &["org.freedesktop.*".to_owned()],
            APPEARANCE_NAMESPACE
        ));
        assert!(!namespace_wanted(
            &["org.gnome.desktop".to_owned()],
            APPEARANCE_NAMESPACE
        ));
    }
}
