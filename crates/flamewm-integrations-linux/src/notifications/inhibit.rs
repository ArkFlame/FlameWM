//! `Inhibit` and `UnInhibit` on `org.freedesktop.Notifications`. An application holds automatic
//! Do Not Disturb until it releases its cookie or leaves the bus. The table is pure, so its rules
//! are tested without a bus; the two handlers only parse arguments and reply.

use dbus::Message;
use dbus::arg::ArgType;
use flamewm_dbus_reactor::MessageDisposition;

use super::error_reply;

/// Most inhibitions one bus name may hold at once.
const MAX_PER_OWNER: usize = 32;
/// Most inhibitions held at once across all bus names.
const MAX_TOTAL: usize = 256;

/// The held inhibitions. Each keeps the unique bus name that took it; only that name may release it.
#[derive(Debug, Default)]
pub(super) struct Inhibitions {
    entries: Vec<Entry>,
    last_cookie: u32,
}

#[derive(Debug)]
struct Entry {
    cookie: u32,
    owner: String,
}

impl Inhibitions {
    /// True when no application holds an inhibition.
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Records an inhibition for `owner` and returns its cookie, or `None` at a limit.
    fn add(&mut self, owner: &str) -> Option<u32> {
        if self.entries.len() >= MAX_TOTAL || self.held_by(owner) >= MAX_PER_OWNER {
            return None;
        }
        let cookie = self.next_cookie();
        self.entries.push(Entry {
            cookie,
            owner: owner.to_owned(),
        });
        Some(cookie)
    }

    /// The next cookie: nonzero and not held by another entry. Zero stays reserved so a caller
    /// that never received a cookie cannot release one by accident. Terminates because the table
    /// holds at most `MAX_TOTAL` cookies, fewer than the 2^32 - 1 nonzero values.
    fn next_cookie(&mut self) -> u32 {
        loop {
            self.last_cookie = self.last_cookie.wrapping_add(1);
            let cookie = self.last_cookie;
            if cookie != 0 && self.entries.iter().all(|entry| entry.cookie != cookie) {
                return cookie;
            }
        }
    }

    /// Drops the inhibition with `cookie` when `owner` took it. Returns whether anything was dropped.
    fn remove(&mut self, owner: &str, cookie: u32) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|entry| entry.cookie != cookie || entry.owner.as_str() != owner);
        self.entries.len() != before
    }

    /// Drops every inhibition `owner` holds. Returns how many there were.
    pub(super) fn release_owner(&mut self, owner: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.owner.as_str() != owner);
        before - self.entries.len()
    }

    fn held_by(&self, owner: &str) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.owner.as_str() == owner)
            .count()
    }
}

/// `Inhibit(application, reason, hints) -> cookie`. The application name, reason and hints only
/// identify the request, so they are checked for shape and not stored. The inhibition belongs to
/// the caller's unique bus name.
pub(super) fn inhibit_call(message: &Message, inhibitions: &mut Inhibitions) -> MessageDisposition {
    if !takes_inhibit_arguments(message) {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "Inhibit takes application, reason and hints",
        );
    }
    let Some(owner) = sender_of(message) else {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "the call has no sender",
        );
    };
    match inhibitions.add(&owner) {
        Some(cookie) => MessageDisposition::Reply(message.method_return().append1(cookie)),
        None => error_reply(
            message,
            "org.freedesktop.DBus.Error.LimitsExceeded",
            "too many notification inhibitions held",
        ),
    }
}

/// `UnInhibit(cookie)`. Only the caller that took the cookie can release it.
pub(super) fn uninhibit_call(
    message: &Message,
    inhibitions: &mut Inhibitions,
) -> MessageDisposition {
    let Ok(cookie) = message.read1::<u32>() else {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "UnInhibit takes a cookie",
        );
    };
    let Some(owner) = sender_of(message) else {
        return error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "the call has no sender",
        );
    };
    if inhibitions.remove(&owner, cookie) {
        MessageDisposition::Reply(message.method_return())
    } else {
        error_reply(
            message,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "no inhibition with that cookie for this caller",
        )
    }
}

/// True for `(s application, s reason, a{sv} hints)` and nothing after it.
fn takes_inhibit_arguments(message: &Message) -> bool {
    let mut args = message.iter_init();
    if args.read::<&str>().is_err() || args.read::<&str>().is_err() {
        return false;
    }
    if args.arg_type() != ArgType::Array || args.signature() != "a{sv}" {
        return false;
    }
    args.next();
    args.arg_type() == ArgType::Invalid
}

fn sender_of(message: &Message) -> Option<String> {
    message.sender().as_deref().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::Inhibitions;

    #[test]
    fn cookies_are_nonzero_and_distinct() {
        let mut table = Inhibitions::default();
        let first = table.add(":1.5").expect("first");
        let second = table.add(":1.5").expect("second");
        assert_ne!(first, 0);
        assert_ne!(first, second);
    }

    #[test]
    fn only_the_taking_owner_releases_a_cookie() {
        let mut table = Inhibitions::default();
        let cookie = table.add(":1.5").expect("add");
        assert!(
            !table.remove(":1.6", cookie),
            "another caller cannot release it"
        );
        assert!(!table.is_empty());
        assert!(table.remove(":1.5", cookie));
        assert!(table.is_empty());
        assert!(!table.remove(":1.5", cookie), "a released cookie is gone");
    }

    #[test]
    fn leaving_the_bus_releases_only_that_owner() {
        let mut table = Inhibitions::default();
        table.add(":1.5").expect("a");
        table.add(":1.5").expect("b");
        table.add(":1.6").expect("c");
        assert_eq!(table.release_owner(":1.5"), 2);
        assert_eq!(table.release_owner(":1.5"), 0);
        assert!(!table.is_empty(), "the other owner still holds one");
    }

    #[test]
    fn per_owner_and_total_limits_refuse_new_inhibitions() {
        let mut table = Inhibitions::default();
        for _ in 0..super::MAX_PER_OWNER {
            table.add(":1.5").expect("within the owner limit");
        }
        assert!(table.add(":1.5").is_none(), "owner limit reached");
        for _ in super::MAX_PER_OWNER..super::MAX_TOTAL {
            table
                .add(&format!(":1.{}", 100 + table.entries.len()))
                .expect("within total");
        }
        assert!(table.add(":1.999").is_none(), "total limit reached");
    }

    #[test]
    fn cookie_wraps_past_zero_and_skips_a_held_value() {
        let mut table = Inhibitions {
            entries: Vec::new(),
            last_cookie: u32::MAX,
        };
        let wrapped = table.add(":1.5").expect("wrap");
        assert_eq!(wrapped, 1, "zero is skipped on wrap");
        table.last_cookie = u32::MAX;
        table.entries.push(super::Entry {
            cookie: 1,
            owner: ":1.6".to_owned(),
        });
        let next = table.add(":1.5").expect("skip held");
        assert_eq!(next, 2, "a held cookie is not reissued");
    }
}
