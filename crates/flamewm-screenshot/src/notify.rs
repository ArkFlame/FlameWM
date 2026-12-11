//! Post-capture notifications and the recording stop control through one direct D-Bus client
//! on the session bus (freedesktop Notifications). No `notify-send`, `gdbus` or `dbus-monitor`
//! subprocess is spawned.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use flamewm_dbus_reactor::{
    BusKind, BusPump, Message, MessageDisposition, MessageItem, MessageItemArray, MessageItemDict,
    MessageType, Signature,
};

const NOTIFY_NAME: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// Upper bound on how long the reader sleeps before rechecking `shutdown`. Stop actions arrive
/// on the bus fd and wake the wait at once. `Drop` (a recording ended without a stop click) does
/// not wait: the detached reader notices `shutdown` within this interval and exits on its own.
const SHUTDOWN_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Builds an `org.freedesktop.Notifications.Notify` call. `actions` is a flat key/label list.
fn notify_call(
    summary: &str,
    body: &str,
    actions: &[&str],
    expire_ms: i32,
    urgency: Option<u8>,
) -> Result<Message, String> {
    let items: Vec<MessageItem> = actions
        .iter()
        .map(|action| MessageItem::Str((*action).to_owned()))
        .collect();
    let actions =
        MessageItemArray::new(items, Signature::new("as").expect("valid action signature"))
            .map_err(|error| format!("invalid action array: {error:?}"))?;
    let mut hint_items = Vec::new();
    if let Some(level) = urgency {
        hint_items.push((
            MessageItem::Str("urgency".to_owned()),
            MessageItem::Variant(Box::new(MessageItem::Byte(level))),
        ));
    }
    let hints = MessageItemDict::new(
        hint_items,
        Signature::new("s").expect("valid hint key signature"),
        Signature::new("v").expect("valid hint value signature"),
    )
    .map_err(|error| format!("invalid hint dict: {error:?}"))?;
    Ok(
        Message::new_method_call(NOTIFY_NAME, NOTIFY_PATH, NOTIFY_NAME, "Notify")?
            .append1("FlameWM")
            .append1(0_u32)
            .append1("")
            .append1(summary)
            .append1(body)
            .append1(actions)
            .append1(hints)
            .append1(expire_ms),
    )
}

fn close_call(id: u32) -> Result<Message, String> {
    Ok(
        Message::new_method_call(NOTIFY_NAME, NOTIFY_PATH, NOTIFY_NAME, "CloseNotification")?
            .append1(id),
    )
}

fn watch_actions_call() -> Result<Message, String> {
    Ok(
        Message::new_method_call(DBUS_NAME, DBUS_PATH, DBUS_NAME, "AddMatch")?.append1(
            "type='signal',interface='org.freedesktop.Notifications',member='ActionInvoked'",
        ),
    )
}

/// `None` covers a missing daemon (no reply), an error reply, or a malformed reply.
fn notification_id(reply: Option<&Message>) -> Option<u32> {
    reply.and_then(|reply| reply.read1::<u32>().ok())
}

/// Only an `ActionInvoked` signal for our id with the `stop` key counts as a stop request.
fn is_stop_action(message: &Message, id: u32) -> bool {
    message.msg_type() == MessageType::Signal
        && message
            .interface()
            .is_some_and(|iface| &*iface == NOTIFY_NAME)
        && message
            .member()
            .is_some_and(|member| &*member == "ActionInvoked")
        && message
            .read2::<u32, &str>()
            .is_ok_and(|(invoked, action)| invoked == id && action == "stop")
}

pub fn captured(saved: Option<&Path>, copied: bool) {
    let body = match (saved, copied) {
        (Some(path), true) => format!("Saved to {} and copied to clipboard", path.display()),
        (Some(path), false) => format!("Saved to {}", path.display()),
        (None, true) => "Copied to clipboard".to_owned(),
        (None, false) => return,
    };
    let pump = match BusPump::connect(BusKind::Session) {
        Ok(pump) => pump,
        Err(error) => {
            eprintln!("FlameWM: notification unavailable: {error}");
            return;
        }
    };
    let Ok(call) = notify_call("Screenshot captured", &body, &[], 3000, Some(0)) else {
        return;
    };
    if let Err(error) = pump.send(call) {
        eprintln!("FlameWM: notification unavailable: {error}");
        return;
    }
    // Flush the queued call without waiting for a reply: notification service activation
    // must never add latency to the capture/clipboard path.
    let _ = pump.wait_ready(Duration::ZERO);
}

/// Visible "Stop recording" control: a persistent notification whose Stop action sets `stop`.
/// A single session-bus client sends `Notify`/`CloseNotification` and receives `ActionInvoked`.
pub struct StopIndicator {
    id: u32,
    shutdown: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

pub fn recording_indicator(stop: Arc<AtomicBool>) -> Option<StopIndicator> {
    let pump = BusPump::connect(BusKind::Session).ok()?;
    let watch = watch_actions_call().ok()?;
    pump.call(watch, REPLY_TIMEOUT).ok()?;
    let notify = notify_call(
        "Recording screen",
        "Press Stop recording to finish",
        &["stop", "Stop recording"],
        0,
        None,
    )
    .ok()?;
    let reply = pump.call(notify, REPLY_TIMEOUT).ok();
    let id = notification_id(reply.as_ref())?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let worker_shutdown = Arc::clone(&shutdown);
    let reader = thread::spawn(move || listen_for_stop(pump, id, stop, worker_shutdown));
    Some(StopIndicator {
        id,
        shutdown,
        reader: Some(reader),
    })
}

/// Owns the connection for the whole recording. Stops on a matching action, on shutdown, or
/// on I/O failure. A stop click removes the notification here; on shutdown `Drop` already sent
/// the close, so the reader stays quiet and never fires `stop` after the recording ended.
fn listen_for_stop(pump: BusPump, id: u32, stop: Arc<AtomicBool>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::Relaxed) {
        if pump.wait_ready(SHUTDOWN_CHECK_INTERVAL).is_err() {
            break;
        }
        let mut invoked = false;
        if pump
            .on_ready(|message| {
                if is_stop_action(message, id) {
                    // A click that lands after `Drop` set `shutdown` is stale: the recording
                    // it would stop has already finished.
                    if !shutdown.load(Ordering::Relaxed) {
                        stop.store(true, Ordering::Relaxed);
                    }
                    invoked = true;
                    MessageDisposition::Handled
                } else {
                    MessageDisposition::Unhandled
                }
            })
            .is_err()
        {
            break;
        }
        if invoked {
            break;
        }
    }
    if shutdown.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(close) = close_call(id) {
        let _ = pump.call(close, REPLY_TIMEOUT);
    }
}

/// Fire-and-forget `CloseNotification` on a fresh connection, flushed like `captured`: the
/// recording thread never waits for the notification service.
fn close_detached(id: u32) {
    let Ok(pump) = BusPump::connect(BusKind::Session) else {
        return;
    };
    let Ok(call) = close_call(id) else {
        return;
    };
    if pump.send(call).is_ok() {
        let _ = pump.wait_ready(Duration::ZERO);
    }
}

impl Drop for StopIndicator {
    fn drop(&mut self) {
        // Set first so the reader ignores any stop action that races the close below.
        self.shutdown.store(true, Ordering::Relaxed);
        close_detached(self.id);
        // Detached, not joined. The reader exits within SHUTDOWN_CHECK_INTERVAL and nothing
        // waits for it, so process exit cannot hang on it.
        drop(self.reader.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(id: u32, action: &str, interface: &str, member: &str) -> Message {
        Message::new_signal(NOTIFY_PATH, interface, member)
            .expect("valid signal")
            .append2(id, action)
    }

    fn notify_reply() -> Message {
        let mut call = Message::new_method_call(NOTIFY_NAME, NOTIFY_PATH, NOTIFY_NAME, "Notify")
            .expect("valid call");
        // A locally built call has serial 0; libdbus rejects a reply with reply_serial 0.
        call.set_serial(1);
        Message::new_method_return(&call)
            .expect("method return")
            .append1(42_u32)
    }

    #[test]
    fn stop_action_requires_the_right_signal_id_and_key() {
        let stop = signal(7, "stop", NOTIFY_NAME, "ActionInvoked");
        assert!(is_stop_action(&stop, 7));
        assert!(!is_stop_action(&stop, 8)); // stale notification id
        assert!(!is_stop_action(
            &signal(7, "other", NOTIFY_NAME, "ActionInvoked"),
            7
        ));
        assert!(!is_stop_action(
            &signal(7, "stop", NOTIFY_NAME, "NotificationClosed"),
            7
        ));
        assert!(!is_stop_action(
            &signal(7, "stop", DBUS_NAME, "ActionInvoked"),
            7
        ));
    }

    #[test]
    fn method_calls_and_malformed_signals_are_ignored() {
        let call = Message::new_method_call(NOTIFY_NAME, NOTIFY_PATH, NOTIFY_NAME, "ActionInvoked")
            .expect("valid call");
        assert!(!is_stop_action(&call, 7));
        let malformed = Message::new_signal(NOTIFY_PATH, NOTIFY_NAME, "ActionInvoked")
            .expect("valid signal")
            .append1("stop");
        assert!(!is_stop_action(&malformed, 7));
    }

    #[test]
    fn absent_or_invalid_notify_reply_degrades_to_none() {
        assert_eq!(notification_id(None), None); // no daemon answered
        assert_eq!(notification_id(Some(&notify_reply())), Some(42));
        let mut call = Message::new_method_call(NOTIFY_NAME, NOTIFY_PATH, NOTIFY_NAME, "Notify")
            .expect("valid call");
        call.set_serial(1);
        let invalid = Message::new_method_return(&call)
            .expect("method return")
            .append1("not an id");
        assert_eq!(notification_id(Some(&invalid)), None);
    }

    #[test]
    fn notify_call_carries_all_freedesktop_arguments() {
        let call = notify_call(
            "Recording screen",
            "Press Stop recording to finish",
            &["stop", "Stop recording"],
            3000,
            Some(0),
        )
        .expect("valid Notify call");
        let mut args = call.iter_init();
        assert_eq!(args.get::<&str>(), Some("FlameWM"));
        assert!(args.next());
        assert_eq!(args.get::<u32>(), Some(0));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some(""));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some("Recording screen"));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some("Press Stop recording to finish"));
        assert!(args.next());
        let actions = args.get::<Vec<String>>().expect("as action array");
        assert_eq!(actions, ["stop".to_owned(), "Stop recording".to_owned()]);
        assert!(args.next());
        let MessageItem::Dict(hints) = args.get::<MessageItem>().expect("a{sv} hints") else {
            panic!("hints must be a dict");
        };
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].0, MessageItem::Str("urgency".to_owned()));
        assert_eq!(
            hints[0].1,
            MessageItem::Variant(Box::new(MessageItem::Byte(0)))
        );
        assert!(args.next());
        assert_eq!(args.get::<i32>(), Some(3000));
        assert!(!args.next(), "Notify has exactly eight arguments");
    }

    #[test]
    fn close_and_watch_calls_carry_exact_arguments() {
        let close = close_call(9).expect("valid CloseNotification call");
        assert!(
            close
                .member()
                .is_some_and(|member| &*member == "CloseNotification")
        );
        let mut args = close.iter_init();
        assert_eq!(args.get::<u32>(), Some(9));
        assert!(!args.next());

        let watch = watch_actions_call().expect("valid AddMatch call");
        assert!(watch.member().is_some_and(|member| &*member == "AddMatch"));
        let mut args = watch.iter_init();
        assert_eq!(
            args.get::<&str>(),
            Some("type='signal',interface='org.freedesktop.Notifications',member='ActionInvoked'")
        );
        assert!(!args.next());
    }
}
