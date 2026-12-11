//! Pins an exported agent object to the unique bus name that owns the well-known service it talks
//! to (polkit, `BlueZ`, `NetworkManager`). Only that owner may call the agent; any other sender gets
//! `org.freedesktop.DBus.Error.AccessDenied` and the call has no effect.
//!
//! The owner is resolved with a bounded `GetNameOwner` on the same connection. A failed lookup
//! leaves the pin empty, so the call is refused (fail closed). A sender that does not match the
//! cached owner triggers a fresh lookup, at most once per `RELOOKUP_INTERVAL`, which picks up a
//! restarted service without turning a flood of foreign calls into bus round trips.

use std::ffi::CString;
use std::time::{Duration, Instant};

use dbus::Message;
use dbus::strings::ErrorName;
use flamewm_dbus_reactor::BusPump;

const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_ROOT: &str = "/org/freedesktop/DBus";
const DBUS_INTERFACE: &str = "org.freedesktop.DBus";
const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const ACCESS_DENIED_TEXT: &str = "caller is not the owner of the agent service";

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
        lookup: impl FnOnce() -> Option<String>,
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
        self.owner = lookup().filter(|owner| !owner.is_empty());
        sender_allowed(self.owner.as_deref(), sender)
    }
}

/// Resolves the unique name that owns `name` on the pump's bus. Bounded by
/// `OWNER_LOOKUP_TIMEOUT`; any error yields `None`.
#[must_use]
pub fn name_owner(pump: &BusPump, name: &str) -> Option<String> {
    let call = Message::new_method_call(DBUS_SERVICE, DBUS_ROOT, DBUS_INTERFACE, "GetNameOwner")
        .ok()?
        .append1(name.to_owned());
    pump.call(call, OWNER_LOOKUP_TIMEOUT)
        .ok()?
        .read1::<String>()
        .ok()
}

/// `AccessDenied` error reply for `call`. The fixed name is a valid D-Bus error name, so the
/// fallback below is unreachable in practice; it still sends an error, never a success.
#[must_use]
pub fn access_denied(call: &Message) -> Message {
    let text = CString::new(ACCESS_DENIED_TEXT).unwrap_or_default();
    match ErrorName::new(ACCESS_DENIED).ok() {
        Some(name) => call.error(&name, &text),
        None => call.method_return(),
    }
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
        assert!(pin.allows(Some(":1.5"), now, || Some(":1.5".to_owned())));
        let mut looked_up = false;
        assert!(pin.allows(Some(":1.5"), now, || {
            looked_up = true;
            None
        }));
        assert!(!looked_up);
    }

    #[test]
    fn foreign_sender_is_refused_and_lookup_is_rate_limited() {
        let t0 = Instant::now();
        let mut pin = OwnerPin::default();
        assert!(pin.allows(Some(":1.5"), t0, || Some(":1.5".to_owned())));
        let mut lookups = 0;
        // A foreign caller right after a lookup is refused without another lookup.
        assert!(!pin.allows(Some(":1.9"), t0, || {
            lookups += 1;
            Some(":1.5".to_owned())
        }));
        assert_eq!(lookups, 0);
        // Once the interval has passed, the owner is re-resolved; a restarted service is accepted.
        let later = t0 + RELOOKUP_INTERVAL;
        assert!(pin.allows(Some(":1.7"), later, || {
            lookups += 1;
            Some(":1.7".to_owned())
        }));
        assert_eq!(lookups, 1);
        assert!(!pin.allows(Some(":1.5"), later, || {
            lookups += 1;
            Some(":1.7".to_owned())
        }));
    }

    #[test]
    fn failed_lookup_fails_closed_and_retries_after_interval() {
        let t0 = Instant::now();
        let mut pin = OwnerPin::default();
        assert!(!pin.allows(Some(":1.5"), t0, || None));
        let mut lookups = 0;
        assert!(!pin.allows(Some(":1.5"), t0, || {
            lookups += 1;
            Some(":1.5".to_owned())
        }));
        assert_eq!(lookups, 0);
        let later = t0 + RELOOKUP_INTERVAL;
        assert!(pin.allows(Some(":1.5"), later, || {
            lookups += 1;
            Some(":1.5".to_owned())
        }));
        assert_eq!(lookups, 1);
    }

    #[test]
    fn empty_lookup_result_is_not_an_owner() {
        let mut pin = OwnerPin::default();
        assert!(!pin.allows(Some(""), Instant::now(), || Some(String::new())));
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
}
