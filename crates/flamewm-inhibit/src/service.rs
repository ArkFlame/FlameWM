//! Session-bus inhibit service. It serves the two freedesktop interfaces that players, browsers and
//! presentation tools call to keep the screen on:
//!
//! - `org.freedesktop.ScreenSaver`: `Inhibit` and `UnInhibit`, at `/ScreenSaver` and
//!   `/org/freedesktop/ScreenSaver`.
//! - `org.freedesktop.PowerManagement.Inhibit`: `Inhibit`, `UnInhibit` and `HasInhibit`, at
//!   `/org/freedesktop/PowerManagement/Inhibit`, on the `org.freedesktop.PowerManagement` name.
//!
//! A name another service already holds is left to that service, and the other name is still
//! served. Each inhibition is keyed by the caller's unique bus name, and the owner watch drops its
//! inhibitions when that name leaves the bus. The caller owns the connection: it registers
//! [`InhibitService::watch`] with its event loop and calls [`InhibitService::on_ready`] when it is
//! readable. With no session bus the service stays off.

use std::cell::RefCell;
use std::ffi::CString;
use std::time::Duration;

use dbus::strings::ErrorName;
use flamewm_dbus_reactor::{
    BusKind, BusPump, BusWatch, MatchSubscription, Message, MessageDisposition, MessageItem,
    NameRequest, from_bus_daemon,
};

use crate::table::LimitReached;
use crate::{add, clear, is_inhibited, release_owner, remove};

const SCREEN_SAVER_NAME: &str = "org.freedesktop.ScreenSaver";
const SCREEN_SAVER_IF: &str = "org.freedesktop.ScreenSaver";
const SCREEN_SAVER_PATHS: [&str; 2] = ["/ScreenSaver", "/org/freedesktop/ScreenSaver"];
const POWER_NAME: &str = "org.freedesktop.PowerManagement";
const POWER_IF: &str = "org.freedesktop.PowerManagement.Inhibit";
const POWER_PATH: &str = "/org/freedesktop/PowerManagement/Inhibit";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const BUS_IF: &str = "org.freedesktop.DBus";
const OWNER_CHANGED: &str = "NameOwnerChanged";
/// Watches every name change on the bus. Only a unique name that left is acted on, see [`gone_unique_name`].
const OWNER_RULE: &str = "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'";
/// Bound on each name claim. A claim runs on the loop thread, so a slow daemon must not stall it.
const NAME_TIMEOUT: Duration = Duration::from_millis(250);
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const LIMITS_EXCEEDED: &str = "org.freedesktop.DBus.Error.LimitsExceeded";

/// What the caller's event loop does with the bus descriptor after a drain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ready {
    /// The connection is alive: keep watching its descriptor.
    Continue,
    /// The connection is gone and its inhibitions were dropped: stop watching it.
    Lost,
}

/// The bus connection and its owner watch. The owner watch lives as long as this value, so the
/// caller keeps it alive for as long as it serves calls. After a [`Ready::Lost`] the caller calls
/// [`InhibitService::redial`] to open a fresh connection; the state is swapped in place.
pub struct InhibitService {
    owner_watch: RefCell<MatchSubscription>,
    pump: RefCell<BusPump>,
}

/// Opens the session bus and claims the inhibit names. Returns `None` when the bus is missing, no
/// name can be claimed, or the owner watch cannot be set up: without the watch, inhibitions of
/// clients that crash could never be released, so none is served.
#[must_use]
pub fn connect() -> Option<InhibitService> {
    let (pump, owner_watch) = open()?;
    Some(InhibitService {
        owner_watch: RefCell::new(owner_watch),
        pump: RefCell::new(pump),
    })
}

/// One fresh session connection with the names claimed and the owner watch armed. Shared by the
/// first connect and every redial, so a re-dialled service serves exactly what a new one does.
fn open() -> Option<(BusPump, MatchSubscription)> {
    let pump = match BusPump::connect(BusKind::Session) {
        Ok(pump) => pump,
        Err(error) => {
            eprintln!("flamewm: inhibit service unavailable: {error}");
            return None;
        }
    };
    let claimed_screen_saver = claim(&pump, SCREEN_SAVER_NAME);
    let claimed_power = claim(&pump, POWER_NAME);
    if !(claimed_screen_saver || claimed_power) {
        return None;
    }
    let owner_watch = match pump.add_match(OWNER_RULE) {
        Ok(watch) => watch,
        Err(error) => {
            eprintln!("flamewm: inhibit service owner watch not set: {error}");
            return None;
        }
    };
    Some((pump, owner_watch))
}

impl InhibitService {
    /// The descriptor to poll. Read on each call, not cached: libdbus closes the descriptor when the
    /// connection drops, so a cached number could name another file. A closed connection yields a
    /// quiet watch that never reports readiness.
    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.pump.borrow().watch_or_quiet()
    }

    /// Drains the bus and serves its calls. A lost connection drops every inhibition, since their
    /// owners can no longer be tracked.
    pub fn on_ready(&self) -> Ready {
        let pump = self.pump.borrow();
        let result = pump.on_ready(dispatch);
        if let Err(error) = &result {
            eprintln!("flamewm: inhibit service bus error: {error}");
        }
        if result.is_err() || !pump.is_connected() {
            clear();
            return Ready::Lost;
        }
        Ready::Continue
    }

    /// Replaces a lost connection with a fresh one that has the names claimed again. Returns `false`
    /// while the bus still refuses; the old, closed state is then kept and the caller retries later.
    pub fn redial(&self) -> bool {
        let Some((pump, owner_watch)) = open() else {
            return false;
        };
        // The old subscription goes first, while its connection still exists to queue the RemoveMatch.
        *self.owner_watch.borrow_mut() = owner_watch;
        *self.pump.borrow_mut() = pump;
        true
    }
}

/// Claims one well-known name without queueing. A name held elsewhere is reported and left alone.
fn claim(pump: &BusPump, name: &str) -> bool {
    match pump.request_name_within(name, NAME_TIMEOUT) {
        Ok(NameRequest::Owned) => true,
        Ok(NameRequest::Taken(code)) => {
            eprintln!(
                "flamewm: {name} belongs to another service (bus result {code}); its inhibitions are not served here"
            );
            false
        }
        Err(error) => {
            eprintln!("flamewm: {name} not claimed: {error}");
            false
        }
    }
}

/// Routes one incoming message. Unknown methods fall through to the pump's default error reply.
fn dispatch(message: &Message) -> MessageDisposition {
    let path = message.path();
    let path = path.as_deref();
    let interface = message.interface();
    let interface = interface.as_deref();
    let member = message.member();
    let member = member.as_deref();
    match (interface, member) {
        (Some(BUS_IF), Some(OWNER_CHANGED)) => {
            if let Some(owner) = released_owner(message) {
                release_owner(&owner);
            }
            MessageDisposition::Handled
        }
        (Some(SCREEN_SAVER_IF), Some(member))
            if path.is_some_and(|path| SCREEN_SAVER_PATHS.contains(&path)) =>
        {
            match member {
                "Inhibit" => inhibit_call(message),
                "UnInhibit" => uninhibit_call(message),
                _ => MessageDisposition::Unhandled,
            }
        }
        (Some(POWER_IF), Some(member)) if path == Some(POWER_PATH) => match member {
            "Inhibit" => inhibit_call(message),
            "UnInhibit" => uninhibit_call(message),
            "HasInhibit" => {
                MessageDisposition::Reply(message.method_return().append1(is_inhibited()))
            }
            _ => MessageDisposition::Unhandled,
        },
        _ => MessageDisposition::Unhandled,
    }
}

/// `Inhibit(application, reason) -> cookie`. The arguments only identify the request, so they are
/// checked for type and not stored. The inhibition belongs to the caller's unique name.
fn inhibit_call(message: &Message) -> MessageDisposition {
    if !takes_two_strings(message) {
        return error_reply(message, INVALID_ARGS, "Inhibit takes two strings");
    }
    let Some(owner) = sender_of(message) else {
        return error_reply(message, INVALID_ARGS, "the call has no sender");
    };
    match add(&owner) {
        Ok(cookie) => MessageDisposition::Reply(message.method_return().append1(cookie)),
        Err(LimitReached) => error_reply(message, LIMITS_EXCEEDED, "too many inhibitions held"),
    }
}

/// `UnInhibit(cookie)`. Only the caller that took the cookie can release it.
fn uninhibit_call(message: &Message) -> MessageDisposition {
    let Ok(cookie) = message.read1::<u32>() else {
        return error_reply(message, INVALID_ARGS, "UnInhibit takes a cookie");
    };
    let Some(owner) = sender_of(message) else {
        return error_reply(message, INVALID_ARGS, "the call has no sender");
    };
    if remove(&owner, cookie) {
        MessageDisposition::Reply(message.method_return())
    } else {
        error_reply(
            message,
            INVALID_ARGS,
            "no inhibition with that cookie for this caller",
        )
    }
}

/// True when the call carries exactly two string arguments, the `Inhibit(application, reason)` shape.
fn takes_two_strings(message: &Message) -> bool {
    matches!(
        message.get_items().as_slice(),
        [MessageItem::Str(_), MessageItem::Str(_)]
    )
}

fn sender_of(message: &Message) -> Option<String> {
    message.sender().as_deref().map(str::to_owned)
}

/// The unique name the bus daemon reports as gone in a `NameOwnerChanged`, if this is one. The
/// sender is checked because a peer can address a signal with the same interface and member.
fn released_owner(message: &Message) -> Option<String> {
    if message.path().as_deref() != Some(BUS_PATH)
        || message.interface().as_deref() != Some(BUS_IF)
        || message.member().as_deref() != Some(OWNER_CHANGED)
        || !from_bus_daemon(message.sender().as_deref())
    {
        return None;
    }
    match message.get_items().as_slice() {
        [
            MessageItem::Str(name),
            MessageItem::Str(_previous),
            MessageItem::Str(new_owner),
        ] => gone_unique_name(name.as_str(), new_owner.as_str()).map(str::to_owned),
        _ => None,
    }
}

/// Pure: a unique name (`:1.N`) whose new owner is empty has left the bus. Well-known names
/// never own an inhibition, so their changes are ignored.
#[must_use]
fn gone_unique_name<'a>(name: &'a str, new_owner: &str) -> Option<&'a str> {
    (name.starts_with(':') && new_owner.is_empty()).then_some(name)
}

/// An error reply to `message`. The names are constant valid D-Bus error names.
fn error_reply(message: &Message, name: &str, text: &str) -> MessageDisposition {
    let name = ErrorName::new(name).expect("D-Bus error names in this module are constants");
    let text = CString::new(text).unwrap_or_default();
    MessageDisposition::Reply(message.error(&name, &text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unique_name_leaving_the_bus_is_released() {
        assert_eq!(gone_unique_name(":1.42", ""), Some(":1.42"));
    }

    #[test]
    fn a_unique_name_changing_owner_is_kept() {
        assert_eq!(gone_unique_name(":1.42", ":1.43"), None);
    }

    #[test]
    fn well_known_names_are_not_inhibitor_owners() {
        assert_eq!(gone_unique_name("org.example.Player", ""), None);
    }

    #[test]
    fn only_the_bus_daemon_is_trusted_to_report_owner_changes() {
        assert!(from_bus_daemon(Some("org.freedesktop.DBus")));
        assert!(!from_bus_daemon(Some(":1.9")));
    }
}
