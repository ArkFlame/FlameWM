//! Pins an exported agent object to the unique bus name that owns the well-known service it talks
//! to (polkit, `BlueZ`, `NetworkManager`). Only that owner may call the agent; any other sender gets
//! `org.freedesktop.DBus.Error.AccessDenied` and the call has no effect.
//!
//! The owner is resolved with a bounded `GetNameOwner` on the same connection. A definitive "no
//! owner" answer clears the pin. A failed or timed-out lookup keeps the last known owner: a unique
//! name is never reused, so that entry can only match the process that held the name at the last
//! successful lookup. Every other sender is still refused, and a sender that does not match the
//! cached owner triggers a fresh lookup, at most once per `RELOOKUP_INTERVAL`, which picks up a
//! restarted service without turning a flood of foreign calls into bus round trips.

use std::ffi::CString;
use std::time::{Duration, Instant};

use dbus::Message;
use dbus::arg::messageitem::MessageItem;
use dbus::strings::ErrorName;
use flamewm_dbus_reactor::{BusPump, from_bus_daemon};

const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_ROOT: &str = "/org/freedesktop/DBus";
const DBUS_INTERFACE: &str = "org.freedesktop.DBus";
const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const ACCESS_DENIED_TEXT: &str = "caller is not the owner of the agent service";
const NAME_HAS_NO_OWNER: &str = "org.freedesktop.DBus.Error.NameHasNoOwner";

/// Bounds one owner lookup so a stuck bus cannot hold the shell loop for long.
pub const OWNER_LOOKUP_TIMEOUT: Duration = Duration::from_millis(500);
/// Minimum gap between two owner lookups for the same pin.
pub const RELOOKUP_INTERVAL: Duration = Duration::from_secs(1);

/// Pure policy: allowed only when an owner is known and the sender is exactly that unique name.
#[must_use]
pub fn sender_allowed(owner: Option<&str>, sender: Option<&str>) -> bool {
    match (owner, sender) {
        (Some(owner), Some(sender)) => !owner.is_empty() && owner == sender,
        _ => false,
    }
}

/// Result of one owner lookup.
#[derive(Debug, PartialEq, Eq)]
pub enum OwnerLookup {
    /// The bus reported this unique name as the owner.
    Owner(String),
    /// The bus reported no owner (`NameHasNoOwner`): the cached owner is dropped.
    NoOwner,
    /// The lookup failed or timed out: the last known owner is kept.
    Unavailable,
}

/// Cached owner of one well-known name, with the time of the last lookup.
#[derive(Debug, Default)]
pub struct OwnerPin {
    owner: Option<String>,
    last_lookup: Option<Instant>,
}

impl OwnerPin {
    /// Decides one incoming call. `lookup` runs only when the cached owner does not match `sender`
    /// and the previous lookup is at least `RELOOKUP_INTERVAL` old.
    pub fn allows(
        &mut self,
        sender: Option<&str>,
        now: Instant,
        lookup: impl FnOnce() -> OwnerLookup,
    ) -> bool {
        if sender_allowed(self.owner.as_deref(), sender) {
            return true;
        }
        if self
            .last_lookup
            .is_some_and(|at| now.saturating_duration_since(at) < RELOOKUP_INTERVAL)
        {
            return false;
        }
        self.last_lookup = Some(now);
        match lookup() {
            OwnerLookup::Owner(owner) => self.owner = (!owner.is_empty()).then_some(owner),
            OwnerLookup::NoOwner => self.owner = None,
            OwnerLookup::Unavailable => {}
        }
        sender_allowed(self.owner.as_deref(), sender)
    }
}

/// Resolves the unique name that owns `name` on the pump's bus. Bounded by
/// `OWNER_LOOKUP_TIMEOUT`. `NameHasNoOwner` is a definitive `NoOwner`; every other failure is
/// `Unavailable`.
#[must_use]
pub fn name_owner(pump: &BusPump, name: &str) -> OwnerLookup {
    let Ok(call) =
        Message::new_method_call(DBUS_SERVICE, DBUS_ROOT, DBUS_INTERFACE, "GetNameOwner")
    else {
        return OwnerLookup::Unavailable;
    };
    match pump.call(call.append1(name), OWNER_LOOKUP_TIMEOUT) {
        Ok(reply) => reply
            .read1::<String>()
            .map_or(OwnerLookup::Unavailable, OwnerLookup::Owner),
        Err(error) if error.name() == Some(NAME_HAS_NO_OWNER) => OwnerLookup::NoOwner,
        Err(_) => OwnerLookup::Unavailable,
    }
}

/// Whether a reply to one of our registration calls may be trusted: it came from the bus daemon (a
/// daemon error such as `ServiceUnknown`) or from the unique name that owns `name` now. Called only
/// for a reply whose serial is awaited, so the owner lookup is rare.
#[must_use]
pub fn reply_from_owner(pump: &BusPump, name: &str, sender: Option<&str>) -> bool {
    if from_bus_daemon(sender) {
        return true;
    }
    match name_owner(pump, name) {
        OwnerLookup::Owner(owner) => sender_allowed(Some(owner.as_str()), sender),
        OwnerLookup::NoOwner | OwnerLookup::Unavailable => false,
    }
}

/// `AddMatch` rule that delivers the bus daemon's `NameOwnerChanged` for `name`. The rule only
/// filters broadcasts; [`name_owner_change`] checks the sender on receipt.
#[must_use]
pub fn owner_match_rule(name: &str) -> String {
    format!(
        "type='signal',sender='{DBUS_SERVICE}',path='{DBUS_ROOT}',interface='{DBUS_INTERFACE}',member='NameOwnerChanged',arg0='{name}'"
    )
}

/// Interprets a `NameOwnerChanged` for the well-known `name`: `Some(true)` when it lost the bus
/// name, `Some(false)` when it (re)appeared, `None` for any other message. Pure. Only the bus
/// daemon may report this: a peer can unicast a signal carrying the same interface and member.
#[must_use]
pub fn name_owner_change(message: &Message, name: &str) -> Option<bool> {
    if message.path().as_deref() != Some(DBUS_ROOT)
        || message.interface().as_deref() != Some(DBUS_INTERFACE)
        || message.member().as_deref() != Some("NameOwnerChanged")
        || !from_bus_daemon(message.sender().as_deref())
    {
        return None;
    }
    match message.get_items().as_slice() {
        [
            MessageItem::Str(changed),
            MessageItem::Str(_),
            MessageItem::Str(new),
        ] if changed.as_str() == name => Some(new.is_empty()),
        _ => None,
    }
}

/// `AccessDenied` error reply for `call`. The name is a constant valid D-Bus error name, so the
/// `expect` cannot fire; a refusal is never turned into a success reply.
#[must_use]
pub fn access_denied(call: &Message) -> Message {
    let text = CString::new(ACCESS_DENIED_TEXT).unwrap_or_default();
    let name = ErrorName::new(ACCESS_DENIED).expect("constant access-denied error name");
    call.error(&name, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_owner_denies_everyone() {
        assert!(!sender_allowed(None, Some(":1.5")));
        assert!(!sender_allowed(None, None));
    }

    #[test]
    fn only_the_exact_owner_is_allowed() {
        assert!(sender_allowed(Some(":1.5"), Some(":1.5")));
        assert!(!sender_allowed(Some(":1.5"), Some(":1.6")));
        assert!(!sender_allowed(Some(":1.5"), None));
    }

    #[test]
    fn empty_owner_never_matches() {
        assert!(!sender_allowed(Some(""), Some("")));
        assert!(!sender_allowed(Some(""), None));
    }

    #[test]
    fn matching_cached_owner_skips_lookup() {
        let now = Instant::now();
        let mut pin = OwnerPin::default();
        assert!(pin.allows(Some(":1.5"), now, || OwnerLookup::Owner(":1.5".to_owned())));
        let mut looked_up = false;
        assert!(pin.allows(Some(":1.5"), now, || {
            looked_up = true;
            OwnerLookup::Unavailable
        }));
        assert!(!looked_up);
    }

    #[test]
    fn foreign_sender_is_refused_and_lookup_is_rate_limited() {
        let t0 = Instant::now();
        let mut pin = OwnerPin::default();
        assert!(pin.allows(Some(":1.5"), t0, || OwnerLookup::Owner(":1.5".to_owned())));
        let mut lookups = 0;
        // A foreign caller right after a lookup is refused without another lookup.
        assert!(!pin.allows(Some(":1.9"), t0, || {
            lookups += 1;
            OwnerLookup::Owner(":1.5".to_owned())
        }));
        assert_eq!(lookups, 0);
        // Once the interval has passed, the owner is re-resolved; a restarted service is accepted.
        let later = t0 + RELOOKUP_INTERVAL;
        assert!(pin.allows(Some(":1.7"), later, || {
            lookups += 1;
            OwnerLookup::Owner(":1.7".to_owned())
        }));
        assert_eq!(lookups, 1);
        assert!(!pin.allows(Some(":1.5"), later, || {
            lookups += 1;
            OwnerLookup::Owner(":1.7".to_owned())
        }));
    }

    #[test]
    fn failed_lookup_fails_closed_and_retries_after_interval() {
        let t0 = Instant::now();
        let mut pin = OwnerPin::default();
        assert!(!pin.allows(Some(":1.5"), t0, || OwnerLookup::Unavailable));
        let mut lookups = 0;
        assert!(!pin.allows(Some(":1.5"), t0, || {
            lookups += 1;
            OwnerLookup::Owner(":1.5".to_owned())
        }));
        assert_eq!(lookups, 0);
        let later = t0 + RELOOKUP_INTERVAL;
        assert!(pin.allows(Some(":1.5"), later, || {
            lookups += 1;
            OwnerLookup::Owner(":1.5".to_owned())
        }));
        assert_eq!(lookups, 1);
    }

    #[test]
    fn failed_lookup_keeps_the_last_known_owner() {
        let t0 = Instant::now();
        let mut pin = OwnerPin::default();
        assert!(pin.allows(Some(":1.5"), t0, || OwnerLookup::Owner(":1.5".to_owned())));
        let later = t0 + RELOOKUP_INTERVAL;
        // The bus is unavailable: a foreign caller is still refused...
        assert!(!pin.allows(Some(":1.9"), later, || OwnerLookup::Unavailable));
        // ...but the known owner keeps working without a new lookup.
        let mut lookups = 0;
        assert!(pin.allows(Some(":1.5"), later, || {
            lookups += 1;
            OwnerLookup::Unavailable
        }));
        assert_eq!(lookups, 0);
    }

    #[test]
    fn definitive_no_owner_clears_the_cached_owner() {
        let t0 = Instant::now();
        let mut pin = OwnerPin::default();
        assert!(pin.allows(Some(":1.5"), t0, || OwnerLookup::Owner(":1.5".to_owned())));
        // A foreign call after the interval finds the bus has no owner: the cache is dropped.
        let later = t0 + RELOOKUP_INTERVAL;
        assert!(!pin.allows(Some(":1.9"), later, || OwnerLookup::NoOwner));
        // The former owner no longer matches anything, so its next call needs a fresh lookup.
        let much_later = later + RELOOKUP_INTERVAL;
        let mut lookups = 0;
        assert!(!pin.allows(Some(":1.5"), much_later, || {
            lookups += 1;
            OwnerLookup::NoOwner
        }));
        assert_eq!(lookups, 1);
    }

    #[test]
    fn empty_lookup_result_is_not_an_owner() {
        let mut pin = OwnerPin::default();
        let empty = OwnerLookup::Owner(String::new());
        assert!(!pin.allows(Some(""), Instant::now(), || empty));
    }

    #[test]
    fn access_denied_is_an_error_reply() {
        let mut call = Message::new_method_call("org.flamewm.Test", "/a", "org.flamewm.I", "M")
            .expect("method call");
        call.set_serial(1);
        let mut reply = access_denied(&call);
        assert_eq!(reply.msg_type(), dbus::MessageType::Error);
        let name = reply
            .as_result()
            .err()
            .and_then(|error| error.name().map(str::to_owned));
        assert_eq!(name.as_deref(), Some(ACCESS_DENIED));
    }

    const SERVICE: &str = "org.freedesktop.PolicyKit1";

    fn owner_changed(sender: &str, name: &str, new_owner: &str) -> Message {
        let mut message =
            Message::new_signal(DBUS_ROOT, DBUS_INTERFACE, "NameOwnerChanged").expect("signal");
        message.set_sender(Some(
            dbus::strings::BusName::new(sender).expect("valid bus name"),
        ));
        message.append_items(&[
            MessageItem::Str(name.to_owned()),
            MessageItem::Str(":1.4".to_owned()),
            MessageItem::Str(new_owner.to_owned()),
        ]);
        message
    }

    #[test]
    fn owner_change_is_read_only_from_the_daemon_for_the_named_service() {
        assert_eq!(
            name_owner_change(&owner_changed(DBUS_SERVICE, SERVICE, ""), SERVICE),
            Some(true)
        );
        assert_eq!(
            name_owner_change(&owner_changed(DBUS_SERVICE, SERVICE, ":1.9"), SERVICE),
            Some(false)
        );
        // A peer's unicast copy of the same signal is not the daemon's report.
        assert_eq!(
            name_owner_change(&owner_changed(":1.77", SERVICE, ""), SERVICE),
            None
        );
        // Another service's owner change is not this agent's authority.
        assert_eq!(
            name_owner_change(&owner_changed(DBUS_SERVICE, "org.bluez", ""), SERVICE),
            None
        );
    }

    #[test]
    fn owner_match_rule_names_the_daemon_signal_for_one_service() {
        assert_eq!(
            owner_match_rule(SERVICE),
            "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.freedesktop.PolicyKit1'"
        );
    }
}
