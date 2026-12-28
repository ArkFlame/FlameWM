//! Desktop notices for background failures the user must see without a terminal. Each notice is one
//! freedesktop `Notify` on the session bus. It is sent from a detached thread: the caller never waits
//! on the bus, and a stalled notification daemon only delays that thread.

use std::thread;
use std::time::Duration;

use flamewm_dbus_reactor::{BusKind, BusPump, Message, MessageItem, NotifyRequest};

const APP_NAME: &str = "FlameWM";
/// The freedesktop `urgency` hint for "normal", the level the screenshot failure notice uses.
const URGENCY_NORMAL: u8 = 1;
const EXPIRE_MS: i32 = 6000;
/// Longest body text shown. Longer text is cut on a character boundary, never refused.
const MAX_BODY_CHARS: usize = 240;
/// Bound on draining the queued write before the connection is dropped. A reply is never awaited.
const FLUSH_TIMEOUT: Duration = Duration::from_millis(100);

/// Shows `summary` with `body` as one notice. `source` names the caller in the stderr lines written
/// when the notice cannot be sent. Both texts are escaped as markup, and the body is cut to
/// `MAX_BODY_CHARS`. Returns at once: the send runs on a detached thread.
pub fn send_detached(source: &'static str, summary: &str, body: &str) {
    let summary = escape_markup(summary);
    let body = notice_body(body);
    let spawned = thread::Builder::new()
        .name(format!("{source}-notice"))
        .spawn(move || send(source, &summary, &body));
    if let Err(spawn_error) = spawned {
        eprintln!("{source}: notice not started: {spawn_error}");
    }
}

/// The body text as shown: cut to `MAX_BODY_CHARS` first, then escaped, so no entity is split.
fn notice_body(text: &str) -> String {
    escape_markup(&text.chars().take(MAX_BODY_CHARS).collect::<String>())
}

/// `&` is replaced first so the entities added for `<` and `>` are not escaped again.
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn send(source: &str, summary: &str, body: &str) {
    let call = match notify_call(summary, body) {
        Ok(call) => call,
        Err(error) => {
            eprintln!("{source}: notice not built: {error}");
            return;
        }
    };
    let pump = match BusPump::connect(BusKind::Session) {
        Ok(pump) => pump,
        Err(error) => {
            eprintln!("{source}: notice unavailable: {error}");
            return;
        }
    };
    if let Err(error) = pump.send(call) {
        eprintln!("{source}: notice unavailable: {error}");
        return;
    }
    match pump.flush_outgoing(FLUSH_TIMEOUT) {
        Ok(true) => {}
        Ok(false) => eprintln!("{source}: notice not delivered: flush timed out"),
        Err(error) => eprintln!("{source}: notice not delivered: {error}"),
    }
}

/// `Notify` with no actions and one `urgency` hint. Arguments follow the freedesktop order:
/// app_name, replaces_id, app_icon, summary, body, actions, hints, expire_timeout.
fn notify_call(summary: &str, body: &str) -> Result<Message, String> {
    NotifyRequest {
        app_name: APP_NAME,
        replaces_id: 0,
        summary,
        body,
        actions: &[],
        hints: vec![("urgency", MessageItem::Byte(URGENCY_NORMAL))],
        expire_ms: EXPIRE_MS,
    }
    .into_message()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_call_carries_freedesktop_arguments_in_order() {
        let call = notify_call("Could not mount /dev/sdb1", "udisks said no")
            .expect("valid Notify call");
        let mut args = call.iter_init();
        assert_eq!(args.get::<&str>(), Some(APP_NAME));
        assert!(args.next());
        assert_eq!(args.get::<u32>(), Some(0));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some(""));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some("Could not mount /dev/sdb1"));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some("udisks said no"));
        assert!(args.next());
        let actions = args.get::<Vec<String>>().expect("as action array");
        assert!(actions.is_empty());
        assert!(args.next());
        let MessageItem::Dict(hints) = args.get::<MessageItem>().expect("a{sv} hints") else {
            panic!("hints must be a dict");
        };
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].0, MessageItem::Str("urgency".to_owned()));
        assert_eq!(
            hints[0].1,
            MessageItem::Variant(Box::new(MessageItem::Byte(URGENCY_NORMAL)))
        );
        assert!(args.next());
        assert_eq!(args.get::<i32>(), Some(EXPIRE_MS));
        assert!(!args.next(), "Notify has exactly eight arguments");
    }

    #[test]
    fn markup_is_escaped_with_ampersand_first() {
        assert_eq!(escape_markup("a & <b> &lt;"), "a &amp; &lt;b&gt; &amp;lt;");
        assert_eq!(notice_body("x<y"), "x&lt;y");
    }

    #[test]
    fn body_keeps_at_most_240_characters_on_a_char_boundary() {
        let body = notice_body(&"é".repeat(300));
        assert_eq!(body.chars().count(), MAX_BODY_CHARS);
        assert!(body.chars().all(|c| c == 'é'));
    }

    #[test]
    fn short_body_is_kept_whole() {
        assert_eq!(notice_body("not authorized"), "not authorized");
        assert_eq!(notice_body(""), "");
    }
}
