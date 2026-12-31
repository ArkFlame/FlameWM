//! `org.freedesktop.impl.portal.Inhibit` backend, served on the bus name and object path that `portal.rs`
//! already owns; `portal.rs` dispatches here.
//!
//! `xdg-desktop-portal` forwards `Inhibit(handle, app_id, window, flags, options)` and waits for an empty
//! method return. Only the idle flag (`8`) has an effect here: the backend takes an idle inhibition from
//! the `org.freedesktop.ScreenSaver` service on the session bus. That is the service `flamewm-inhibit`
//! serves inside the window manager, or whichever desktop service owns the name. The inhibition is held
//! under this process's own unique name, so the service drops it if this process exits. The logout, user
//! switch and suspend flags have no `FlameWM` effect and are accepted without a hold.
//!
//! An inhibition ends when the caller closes its request `handle` with `org.freedesktop.impl.portal.Request.Close`
//! (sent by the frontend), or when the frontend's unique name leaves the bus. `CreateMonitor` is not served.

use std::time::Duration;

use flamewm_dbus_reactor::{
    BusPump, Message, MessageDisposition, MessageItem, MessageType, sent_by_bus_daemon,
};

use crate::portal::{OBJECT_PATH, error_reply};
use crate::screencast::name_owner_lost;

const INTERFACE: &str = "org.freedesktop.impl.portal.Inhibit";
const MEMBER: &str = "Inhibit";
const REQUEST_INTERFACE: &str = "org.freedesktop.impl.portal.Request";
const REQUEST_CLOSE: &str = "Close";
const SCREEN_SAVER_NAME: &str = "org.freedesktop.ScreenSaver";
const SCREEN_SAVER_PATH: &str = "/org/freedesktop/ScreenSaver";
const DBUS_INTERFACE: &str = "org.freedesktop.DBus";
const NAME_OWNER_CHANGED: &str = "NameOwnerChanged";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const LIMITS_EXCEEDED: &str = "org.freedesktop.DBus.Error.LimitsExceeded";
const FAILED: &str = "org.freedesktop.portal.Error.Failed";
/// The `flags` bit that inhibits idling in `org.freedesktop.impl.portal.Inhibit.Inhibit`.
const FLAG_IDLE: u32 = 8;
/// Bound on held inhibitions. Each one is a cookie the screen-saver service keeps for this process.
const MAX_HOLDS: usize = 64;
/// Bound on the application label sent to the screen-saver service.
const MAX_LABEL_CHARS: usize = 128;
const REASON: &str = "Inhibited through the desktop portal";
/// Bound on the `Inhibit` call to the screen-saver service: the only call whose reply the serve loop
/// waits for, because the portal answer needs the cookie.
const CALL_TIMEOUT: Duration = Duration::from_secs(1);

/// The validated arguments of one `Inhibit` call.
#[derive(Debug, PartialEq, Eq)]
struct Request {
    handle: String,
    app_id: String,
    flags: u32,
}

/// One idle inhibition this backend holds: the frontend that asked, the request handle, and the cookie
/// the screen-saver service returned.
#[derive(Debug, PartialEq, Eq)]
struct Hold {
    holder: String,
    handle: String,
    cookie: u32,
}

/// The inhibitions held through the portal. Lives in the serve loop beside the screencast backend.
#[derive(Debug, Default)]
pub struct Backend {
    holds: Vec<Hold>,
}

impl Backend {
    /// Answers `Inhibit` on the portal object path and `Request.Close` on a held handle. `None` for any
    /// other message, which the caller then passes on.
    #[must_use]
    pub fn answer(&mut self, pump: &BusPump, message: &Message) -> Option<MessageDisposition> {
        if message.msg_type() != MessageType::MethodCall {
            return None;
        }
        let interface = message.interface()?;
        let member = message.member()?;
        let interface: &str = &interface;
        let member: &str = &member;
        let path = message.path();
        let path: Option<&str> = path.as_deref();
        match (interface, member) {
            (INTERFACE, MEMBER) if path == Some(OBJECT_PATH) => Some(self.inhibit(pump, message)),
            (REQUEST_INTERFACE, REQUEST_CLOSE) => self.close(pump, message),
            _ => None,
        }
    }

    /// Releases the inhibitions of a frontend whose unique name left the bus. Any other signal is ignored.
    pub fn observe_signal(&mut self, pump: &BusPump, message: &Message) {
        if message.msg_type() != MessageType::Signal || !sent_by_bus_daemon(message) {
            return;
        }
        let is_owner_change = message
            .interface()
            .is_some_and(|interface| &*interface == DBUS_INTERFACE)
            && message
                .member()
                .is_some_and(|member| &*member == NAME_OWNER_CHANGED);
        if !is_owner_change {
            return;
        }
        let Some(name) = name_owner_lost(&message.get_items()) else {
            return;
        };
        for cookie in release_holder(&mut self.holds, &name) {
            if let Err(text) = drop_idle_inhibit(pump, cookie) {
                eprintln!("flamewm-screenshot portal: idle inhibit not released: {text}");
            }
        }
    }

    fn inhibit(&mut self, pump: &BusPump, message: &Message) -> MessageDisposition {
        let request = match parse_inhibit(&message.get_items()) {
            Ok(request) => request,
            Err(text) => return error_reply(message, INVALID_ARGS, &text),
        };
        let Some(holder) = sender_of(message) else {
            return error_reply(message, INVALID_ARGS, "the call has no sender");
        };
        // Flags other than idle have no FlameWM effect: accept them without a hold.
        if (request.flags & FLAG_IDLE) == 0 || holds_handle(&self.holds, &holder, &request.handle) {
            return MessageDisposition::Reply(message.method_return());
        }
        if self.holds.len() >= MAX_HOLDS {
            return error_reply(message, LIMITS_EXCEEDED, "too many portal inhibitions held");
        }
        match take_idle_inhibit(pump, &request.app_id) {
            Ok(cookie) => {
                self.holds.push(Hold {
                    holder,
                    handle: request.handle,
                    cookie,
                });
                MessageDisposition::Reply(message.method_return())
            }
            Err(text) => {
                eprintln!("flamewm-screenshot portal: idle inhibit not taken: {text}");
                error_reply(message, FAILED, "idle inhibition is not available")
            }
        }
    }

    /// `Request.Close` on a handle this backend holds. Only the frontend that took the inhibition can end it.
    fn close(&mut self, pump: &BusPump, message: &Message) -> Option<MessageDisposition> {
        let holder = sender_of(message)?;
        let path = message.path();
        let handle: &str = path.as_deref()?;
        let cookie = remove_handle(&mut self.holds, &holder, handle)?;
        if let Err(text) = drop_idle_inhibit(pump, cookie) {
            eprintln!("flamewm-screenshot portal: idle inhibit not released: {text}");
        }
        Some(MessageDisposition::Reply(message.method_return()))
    }
}

/// Parses `(o handle, s app_id, s window, u flags, a{sv} options)`. The window and options are not used.
fn parse_inhibit(items: &[MessageItem]) -> Result<Request, String> {
    let [handle, app_id, _window, flags, _options] = items else {
        return Err(format!("expected 5 arguments, got {}", items.len()));
    };
    let MessageItem::ObjectPath(handle) = handle else {
        return Err("handle must be an object path".into());
    };
    let MessageItem::Str(app_id) = app_id else {
        return Err("app_id must be a string".into());
    };
    let MessageItem::UInt32(flags) = flags else {
        return Err("flags must be a uint32".into());
    };
    let handle: &str = handle;
    Ok(Request {
        handle: handle.to_owned(),
        app_id: app_id.clone(),
        flags: *flags,
    })
}

fn sender_of(message: &Message) -> Option<String> {
    message.sender().as_deref().map(str::to_owned)
}

/// The application label for the screen-saver service: NULs removed and length capped. An empty
/// label becomes a fixed name, so the service always gets a readable one.
fn label(app_id: &str) -> String {
    let cleaned: String = app_id
        .chars()
        .filter(|c| *c != '\0')
        .take(MAX_LABEL_CHARS)
        .collect();
    if cleaned.is_empty() {
        "unknown application".to_owned()
    } else {
        cleaned
    }
}

fn holds_handle(holds: &[Hold], holder: &str, handle: &str) -> bool {
    holds
        .iter()
        .any(|hold| hold.holder == holder && hold.handle == handle)
}

/// Removes the hold for `holder` and `handle` and returns its cookie. A hold of another frontend is kept.
fn remove_handle(holds: &mut Vec<Hold>, holder: &str, handle: &str) -> Option<u32> {
    let index = holds
        .iter()
        .position(|hold| hold.holder == holder && hold.handle == handle)?;
    Some(holds.remove(index).cookie)
}

/// Removes every hold of `holder` and returns their cookies. Holds of other frontends are kept.
fn release_holder(holds: &mut Vec<Hold>, holder: &str) -> Vec<u32> {
    let mut cookies = Vec::new();
    holds.retain(|hold| {
        if hold.holder == holder {
            cookies.push(hold.cookie);
            false
        } else {
            true
        }
    });
    cookies
}

fn screen_saver_call(member: &str) -> Result<Message, String> {
    Message::new_method_call(
        SCREEN_SAVER_NAME,
        SCREEN_SAVER_PATH,
        SCREEN_SAVER_NAME,
        member,
    )
}

/// `org.freedesktop.ScreenSaver.Inhibit(application, reason) -> cookie`, called under this process's name.
fn take_idle_inhibit(pump: &BusPump, app_id: &str) -> Result<u32, String> {
    let call = screen_saver_call("Inhibit")?.append2(label(app_id), REASON.to_owned());
    let reply = pump
        .send_with_reply(call, CALL_TIMEOUT)
        .map_err(|error| error.to_string())?;
    reply
        .read1::<u32>()
        .map_err(|_| "screen-saver reply had no cookie".to_owned())
}

/// `org.freedesktop.ScreenSaver.UnInhibit(cookie)`, sent without waiting. The service only drops a
/// hold and nothing here needs its answer, so no reply is expected. A blocking call would stall the
/// serve loop for `CALL_TIMEOUT` per cookie while the service is unresponsive.
fn drop_idle_inhibit(pump: &BusPump, cookie: u32) -> Result<(), String> {
    let mut call = screen_saver_call("UnInhibit")?.append1(cookie);
    call.set_no_reply(true);
    pump.send(call)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_dbus_reactor::Path as DbusPath;

    fn handle_item(path: &str) -> MessageItem {
        MessageItem::ObjectPath(DbusPath::new(path.to_owned()).unwrap())
    }

    fn args(handle: MessageItem, flags: MessageItem) -> Vec<MessageItem> {
        vec![
            handle,
            MessageItem::Str("org.example.Player".into()),
            MessageItem::Str(String::new()),
            flags,
            MessageItem::Str(String::new()),
        ]
    }

    fn hold(holder: &str, handle: &str, cookie: u32) -> Hold {
        Hold {
            holder: holder.to_owned(),
            handle: handle.to_owned(),
            cookie,
        }
    }

    #[test]
    fn inhibit_arguments_are_parsed() {
        let request = parse_inhibit(&args(
            handle_item("/org/freedesktop/portal/desktop/request/1_2/t"),
            MessageItem::UInt32(8),
        ))
        .unwrap();
        assert_eq!(
            request,
            Request {
                handle: "/org/freedesktop/portal/desktop/request/1_2/t".to_owned(),
                app_id: "org.example.Player".to_owned(),
                flags: 8,
            }
        );
    }

    #[test]
    fn malformed_inhibit_arguments_are_refused() {
        assert!(parse_inhibit(&[MessageItem::UInt32(8)]).is_err());
        assert!(
            parse_inhibit(&args(
                MessageItem::Str("/not/a/path".into()),
                MessageItem::UInt32(8)
            ))
            .is_err()
        );
        assert!(
            parse_inhibit(&args(
                handle_item("/org/freedesktop/portal/desktop/request/1_2/t"),
                MessageItem::Str("8".into())
            ))
            .is_err()
        );
    }

    #[test]
    fn only_the_idle_flag_takes_a_hold() {
        assert_eq!(8 & FLAG_IDLE, FLAG_IDLE);
        assert_eq!(0b1100 & FLAG_IDLE, FLAG_IDLE);
        assert_eq!(1 & FLAG_IDLE, 0);
        assert_eq!(4 & FLAG_IDLE, 0);
    }

    #[test]
    fn label_drops_nul_caps_length_and_names_an_empty_app() {
        assert_eq!(label("org.a\0b"), "org.ab");
        assert_eq!(label(&"x".repeat(500)).chars().count(), MAX_LABEL_CHARS);
        assert_eq!(label("\0"), "unknown application");
        assert_eq!(label(""), "unknown application");
    }

    #[test]
    fn closing_a_handle_is_limited_to_the_frontend_that_took_it() {
        let mut holds = vec![hold(":1.5", "/h/a", 11), hold(":1.6", "/h/a", 12)];
        assert_eq!(remove_handle(&mut holds, ":1.9", "/h/a"), None);
        assert_eq!(remove_handle(&mut holds, ":1.5", "/h/a"), Some(11));
        assert_eq!(holds, vec![hold(":1.6", "/h/a", 12)]);
        assert_eq!(remove_handle(&mut holds, ":1.5", "/h/a"), None);
    }

    #[test]
    fn a_leaving_frontend_releases_only_its_holds() {
        let mut holds = vec![
            hold(":1.5", "/h/a", 11),
            hold(":1.6", "/h/b", 12),
            hold(":1.5", "/h/c", 13),
        ];
        assert_eq!(release_holder(&mut holds, ":1.5"), vec![11, 13]);
        assert_eq!(holds, vec![hold(":1.6", "/h/b", 12)]);
        assert_eq!(release_holder(&mut holds, ":1.5").len(), 0);
    }

    #[test]
    fn a_repeated_inhibit_for_one_handle_is_recognised() {
        let holds = vec![hold(":1.5", "/h/a", 11)];
        assert!(holds_handle(&holds, ":1.5", "/h/a"));
        assert!(!holds_handle(&holds, ":1.5", "/h/b"));
        assert!(!holds_handle(&holds, ":1.6", "/h/a"));
    }
}
