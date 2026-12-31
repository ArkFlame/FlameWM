//! The freedesktop `org.freedesktop.Notifications.Notify` call, built in one place for every `FlameWM`
//! client that posts a notice on the session bus. Each caller keeps its own wording, actions, hints
//! and lifetime; this module only assembles the eight arguments in the specified order.

use crate::{Message, MessageItem, MessageItemArray, MessageItemDict, Signature};

const NOTIFY_SERVICE: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFY_MEMBER: &str = "Notify";

/// The arguments of one `Notify` call. The `app_icon` slot is always empty.
pub struct NotifyRequest<'a> {
    pub app_name: &'a str,
    /// `0` for a new notice; the id of a shown notice to replace it in place.
    pub replaces_id: u32,
    pub summary: &'a str,
    pub body: &'a str,
    /// Flat key and label list: `[key, label, key, label, ...]`. Empty for no actions.
    pub actions: &'a [&'a str],
    /// Hint name and value. Each value is sent as a variant.
    pub hints: Vec<(&'a str, MessageItem)>,
    /// Milliseconds before the server expires the notice; `0` keeps it until it is closed.
    pub expire_ms: i32,
}

impl NotifyRequest<'_> {
    /// Builds the `Notify` method call. It fails only when a bus name or an argument type is
    /// rejected; the fixed destination and signatures never are.
    pub fn into_message(self) -> Result<Message, String> {
        let actions = MessageItemArray::new(
            self.actions
                .iter()
                .map(|action| MessageItem::Str((*action).to_owned()))
                .collect(),
            Signature::new("as").expect("valid action signature"),
        )
        .map_err(|error| format!("invalid action array: {error:?}"))?;
        let hints = MessageItemDict::new(
            self.hints
                .into_iter()
                .map(|(key, value)| {
                    (
                        MessageItem::Str(key.to_owned()),
                        MessageItem::Variant(Box::new(value)),
                    )
                })
                .collect(),
            Signature::new("s").expect("valid hint key signature"),
            Signature::new("v").expect("valid hint value signature"),
        )
        .map_err(|error| format!("invalid hint dict: {error:?}"))?;
        Ok(
            Message::new_method_call(NOTIFY_SERVICE, NOTIFY_PATH, NOTIFY_SERVICE, NOTIFY_MEMBER)?
                .append1(self.app_name)
                .append1(self.replaces_id)
                .append1("")
                .append1(self.summary)
                .append1(self.body)
                .append1(actions)
                .append1(hints)
                .append1(self.expire_ms),
        )
    }
}

/// Escapes the three characters a notification daemon reads as markup in a body. `&` goes first so
/// the entities added for `<` and `>` are not escaped a second time.
#[must_use]
pub fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_follow_the_freedesktop_order() {
        let call = NotifyRequest {
            app_name: "FlameWM Explorer",
            replaces_id: 7,
            summary: "File operation in progress",
            body: "50%",
            actions: &["cancel", "Cancel"],
            hints: vec![("value", MessageItem::Int32(50))],
            expire_ms: 0,
        }
        .into_message()
        .expect("valid Notify call");
        let mut args = call.iter_init();
        assert_eq!(args.get::<&str>(), Some("FlameWM Explorer"));
        assert!(args.next());
        assert_eq!(args.get::<u32>(), Some(7));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some(""));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some("File operation in progress"));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some("50%"));
        assert!(args.next());
        let actions = args.get::<Vec<String>>().expect("as action array");
        assert_eq!(actions, ["cancel".to_owned(), "Cancel".to_owned()]);
        assert!(args.next());
        let MessageItem::Dict(hints) = args.get::<MessageItem>().expect("a{sv} hints") else {
            panic!("hints must be a dict");
        };
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].0, MessageItem::Str("value".to_owned()));
        assert_eq!(
            hints[0].1,
            MessageItem::Variant(Box::new(MessageItem::Int32(50)))
        );
        assert!(args.next());
        assert_eq!(args.get::<i32>(), Some(0));
        assert!(!args.next(), "Notify has exactly eight arguments");
    }
}
