//! Post-capture notifications and the recording stop control through one direct D-Bus client
//! on the session bus (freedesktop Notifications). No `notify-send`, `gdbus` or `dbus-monitor`
//! subprocess is spawned.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use flamewm_dbus_reactor::{
    BusKind, BusPump, Message, MessageDisposition, MessageItem, MessageType, NotifyRequest,
};

const NOTIFY_NAME: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// Bound on draining queued bus writes before a fire-and-forget connection is dropped. A healthy
/// bus drains in one write, so this only caps a stalled daemon.
const FLUSH_TIMEOUT: Duration = Duration::from_millis(100);
/// Total bound on the caller's wait for the reader's notification id: the two bounded setup
/// replies (`AddMatch`, `Notify`) plus a small allowance for `BusPump::connect`, which has no
/// timeout of its own.
const READY_TIMEOUT: Duration = Duration::from_millis(2 * REPLY_TIMEOUT.as_millis() as u64 + 500);
/// Longest single bus wait. The reader has no polling interval: it blocks on the bus fd and wakes
/// for a stop action or for the `Wake` that `Drop` sends. `libdbus` takes this as milliseconds in
/// an `int`, so `i32::MAX` (about 24 days) is the largest value that is not a sentinel.
const WAIT_FOREVER: Duration = Duration::from_millis(i32::MAX as u64);
/// Unicast no-reply call that `Drop` sends to the reader's unique name. Its only job is to make
/// the reader's bus fd readable so a blocked `listen_for_stop` returns at once.
const WAKE_PATH: &str = "/org/flamewm/ScreenshotStop";
const WAKE_INTERFACE: &str = "org.flamewm.ScreenshotStop";
const WAKE_MEMBER: &str = "Wake";

/// Drains the queued writes of a fire-and-forget connection. A zero-timeout wait is not a flush: it
/// makes one pass and returns, so the message can still be queued when the pump is dropped right
/// after. `flush_outgoing` keeps writing until the queue is empty or the bound expires, and a
/// failure is reported instead of lost.
fn flush_before_drop(pump: &BusPump, what: &str) {
    match pump.flush_outgoing(FLUSH_TIMEOUT) {
        Ok(true) => {}
        Ok(false) => eprintln!("FlameWM: {what} not delivered: bus flush timed out"),
        Err(error) => eprintln!("FlameWM: {what} not delivered: {error}"),
    }
}

/// Builds an `org.freedesktop.Notifications.Notify` call. `actions` is a flat key/label list.
fn notify_call(
    summary: &str,
    body: &str,
    actions: &[&str],
    expire_ms: i32,
    urgency: Option<u8>,
) -> Result<Message, String> {
    NotifyRequest {
        app_name: "FlameWM",
        replaces_id: 0,
        summary,
        body,
        actions,
        hints: urgency
            .map(|level| ("urgency", MessageItem::Byte(level)))
            .into_iter()
            .collect(),
        expire_ms,
    }
    .into_message()
}

fn close_call(id: u32) -> Result<Message, String> {
    Ok(
        Message::new_method_call(NOTIFY_NAME, NOTIFY_PATH, NOTIFY_NAME, "CloseNotification")?
            .append1(id),
    )
}

/// Sent to the reader's unique name from a second connection. `no_reply` keeps the reader from
/// owing an answer; the reader consumes it in its handler.
fn wake_call(reader: &str) -> Result<Message, String> {
    let mut wake = Message::new_method_call(reader, WAKE_PATH, WAKE_INTERFACE, WAKE_MEMBER)?;
    wake.set_no_reply(true);
    Ok(wake)
}

fn is_shutdown_wake(message: &Message) -> bool {
    message.msg_type() == MessageType::MethodCall
        && message
            .interface()
            .is_some_and(|iface| &*iface == WAKE_INTERFACE)
        && message
            .member()
            .is_some_and(|member| &*member == WAKE_MEMBER)
}

/// Matches every freedesktop Notifications signal, so both `ActionInvoked` and `NotificationClosed`
/// reach the reader. Each handler filters by member and by our notification id.
fn watch_actions_call() -> Result<Message, String> {
    Ok(
        Message::new_method_call(DBUS_NAME, DBUS_PATH, DBUS_NAME, "AddMatch")?
            .append1("type='signal',interface='org.freedesktop.Notifications'"),
    )
}

/// `None` covers a missing daemon (no reply), an error reply, or a malformed reply.
fn notification_id(reply: Option<&Message>) -> Option<u32> {
    reply.and_then(|reply| reply.read1::<u32>().ok())
}

/// `NotificationClosed` reason 2: dismissed by the user. Closing it from our own `Drop` or stop
/// path has reason 3 (`CloseNotification`), so only a user dismissal counts as a stop request.
fn is_dismissal(message: &Message, id: u32) -> bool {
    message.msg_type() == MessageType::Signal
        && message
            .interface()
            .is_some_and(|iface| &*iface == NOTIFY_NAME)
        && message
            .member()
            .is_some_and(|member| &*member == "NotificationClosed")
        && message
            .read2::<u32, u32>()
            .is_ok_and(|(closed, reason)| closed == id && reason == 2)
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

/// Escapes the three characters a notification daemon reads as markup in a body. `&` goes first so
/// the entities added for `<` and `>` are not escaped a second time.
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The success body, or `None` when there is nothing to announce. The path is user-chosen text in a
/// markup body, so it is escaped.
fn captured_body(saved: Option<&Path>, copied: bool) -> Option<String> {
    let saved = saved.map(|path| escape_markup(&path.to_string_lossy()));
    match (saved.as_deref(), copied) {
        (Some(path), true) => Some(format!("Saved to {path} and copied to clipboard")),
        (Some(path), false) => Some(format!("Saved to {path}")),
        (None, true) => Some("Copied to clipboard".to_owned()),
        (None, false) => None,
    }
}

pub fn captured(saved: Option<&Path>, copied: bool) {
    let Some(body) = captured_body(saved, copied) else {
        return;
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
    flush_before_drop(&pump, "screenshot notification");
}

/// Tells the user that a screenshot or recording failed, since a keybinding run has no terminal to
/// show the stderr line. Only the failure path calls this; a success uses [`captured`].
pub fn failed(what: &str, error: &str) {
    let pump = match BusPump::connect(BusKind::Session) {
        Ok(pump) => pump,
        Err(bus_error) => {
            eprintln!("FlameWM: notification unavailable: {bus_error}");
            return;
        }
    };
    // Notification bodies are markup in most daemons, so the error text is escaped and kept short.
    let body = escape_markup(&error.chars().take(240).collect::<String>());
    let Ok(call) = notify_call(what, &body, &[], 6000, Some(1)) else {
        return;
    };
    if let Err(bus_error) = pump.send(call) {
        eprintln!("FlameWM: notification unavailable: {bus_error}");
        return;
    }
    flush_before_drop(&pump, "failure notification");
}

/// Visible "Stop recording" control: a persistent notification whose Stop action sets `stop`.
/// A single session-bus client sends `Notify`/`CloseNotification` and receives `ActionInvoked`.
pub struct StopIndicator {
    id: u32,
    /// Unique bus name of the reader's connection, the target of the shutdown `Wake`.
    reader_peer: String,
    shutdown: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

/// Shows the persistent "Stop recording" notification and returns its control once the reader holds
/// the notification id. `None` when no indicator could be shown.
///
/// The caller waits a bounded time for the reader to report the notification id. The reader does
/// the bus work (`Connect`, then `AddMatch` and `Notify`, each reply bounded by `REPLY_TIMEOUT`),
/// so the wait is the same work a synchronous setup did, not an extra capture step: a usable
/// indicator needs the id to filter the Stop action. The wait is capped by [`READY_TIMEOUT`]
/// because `BusPump::connect` has no timeout of its own. If the reader fails or does not report in
/// time, the caller records without an indicator. On timeout it also sets `shutdown`, so a reader
/// still setting up exits at its next check instead of blocking on the bus forever; the
/// zero-capacity ready channel means a late `send` cannot succeed after the wait expired.
pub fn recording_indicator(stop: Arc<AtomicBool>) -> Option<StopIndicator> {
    let shutdown = Arc::new(AtomicBool::new(false));
    let worker_shutdown = Arc::clone(&shutdown);
    // `BusPump` is confined to one thread (`Rc<Channel>`), so the reader opens its own
    // connection, registers the signal match and creates the notification inside the thread.
    // It reports the notification id and its unique name back once the bus is ready to read.
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);
    let reader = thread::spawn(move || {
        let opened = (|| {
            let pump = BusPump::connect(BusKind::Session).ok()?;
            // Without a unique name nothing can address the reader to wake it.
            let reader_peer = pump.unique_name()?.to_owned();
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
            if ready_tx.send((id, reader_peer)).is_err() {
                // The caller already timed out and will never own this indicator, so close
                // the persistent notification here instead of leaving it on screen.
                if let Ok(close) = close_call(id) {
                    let _ = pump.call(close, REPLY_TIMEOUT);
                }
                return None;
            }
            Some((pump, id))
        })();
        if let Some((pump, id)) = opened {
            listen_for_stop(pump, id, stop, worker_shutdown);
        }
    });
    let Ok((id, reader_peer)) = ready_rx.recv_timeout(READY_TIMEOUT) else {
        // No `StopIndicator` is returned, so its `Drop` will never set `shutdown`. Set it
        // here so a reader still setting up exits at its loop check instead of blocking in
        // `listen_for_stop` forever. The rendezvous channel means the reader's
        // `ready_tx.send` cannot have completed, so it never reaches `listen_for_stop` once
        // this receiver drops; the failed send is ignored by the reader.
        shutdown.store(true, Ordering::Release);
        return None;
    };
    Some(StopIndicator {
        id,
        reader_peer,
        shutdown,
        reader: Some(reader),
    })
}

/// Owns the connection for the whole recording. Stops on a matching action, on shutdown, or
/// on I/O failure. A stop click removes the notification here; on shutdown `Drop` already sent
/// the close, so the reader stays quiet and never fires `stop` after the recording ended.
/// The wait is event-driven: it returns only for bus traffic, and `Drop` sends a `Wake` after it
/// sets `shutdown`, so the loop condition is always rechecked after the wake.
fn listen_for_stop(pump: BusPump, id: u32, stop: Arc<AtomicBool>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::Acquire) {
        if let Err(error) = pump.wait_ready(WAIT_FOREVER) {
            // The bus failed under a live recording: the stop control ends here and the recording
            // runs to its duration. A failure after `Drop` set `shutdown` is the expected teardown.
            if !shutdown.load(Ordering::Acquire) {
                eprintln!("FlameWM: recording stop control lost: {error}");
            }
            break;
        }
        let mut invoked = false;
        if pump
            .on_ready(|message| {
                if is_shutdown_wake(message) {
                    return MessageDisposition::Handled;
                }
                // A Stop click or a user dismissal both request a stop. Either one that lands
                // after `Drop` set `shutdown` is stale: the recording has already finished.
                if is_stop_action(message, id) || is_dismissal(message, id) {
                    if !shutdown.load(Ordering::Acquire) {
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
    if shutdown.load(Ordering::Acquire) {
        return;
    }
    if let Ok(close) = close_call(id) {
        let _ = pump.call(close, REPLY_TIMEOUT);
    }
}

/// Fire-and-forget on a fresh connection, flushed like `captured`: the recording thread never
/// waits for the notification service. Sends `CloseNotification`, then the `Wake` that releases
/// the reader's blocked bus wait. Both go out in one flush.
fn close_and_wake(id: u32, reader: &str) {
    let Ok(pump) = BusPump::connect(BusKind::Session) else {
        return;
    };
    if let Ok(close) = close_call(id) {
        let _ = pump.send(close);
    }
    if let Ok(wake) = wake_call(reader) {
        let _ = pump.send(wake);
    }
    flush_before_drop(&pump, "recording stop notification");
}

impl Drop for StopIndicator {
    fn drop(&mut self) {
        // Set first (Release pairs with the reader's Acquire) so the reader ignores any stop
        // action that races the close below and exits when the wake arrives.
        self.shutdown.store(true, Ordering::Release);
        // A reader that already returned closed the notification itself and released its unique
        // name. Opening another connection to close the id again could hit a reused id, and the
        // `Wake` would target a name that no longer belongs to us, so only wake a live reader.
        let reader_running = self
            .reader
            .as_ref()
            .is_some_and(|reader| !reader.is_finished());
        if reader_running {
            close_and_wake(self.id, &self.reader_peer);
        }
        // A still-running reader returns as soon as its `Wake` is dispatched; it stays detached
        // so process exit cannot hang on it. A finished reader is reaped instead of detached.
        if let Some(reader) = self.reader.take()
            && reader.is_finished()
        {
            let _ = reader.join();
        }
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
    fn shutdown_wake_is_recognised_and_is_not_a_stop_action() {
        let wake = wake_call(":1.42").expect("valid wake call");
        assert!(is_shutdown_wake(&wake));
        assert!(!is_stop_action(&wake, 7));
        assert!(!is_shutdown_wake(&signal(
            7,
            "stop",
            NOTIFY_NAME,
            "ActionInvoked"
        )));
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
            Some("type='signal',interface='org.freedesktop.Notifications'")
        );
        assert!(!args.next());
    }

    #[test]
    fn success_body_escapes_the_path_and_keeps_its_wording() {
        let path = Path::new("/home/a&b/<shot>.png");
        assert_eq!(
            captured_body(Some(path), true).as_deref(),
            Some("Saved to /home/a&amp;b/&lt;shot&gt;.png and copied to clipboard")
        );
        assert_eq!(
            captured_body(Some(path), false).as_deref(),
            Some("Saved to /home/a&amp;b/&lt;shot&gt;.png")
        );
        assert_eq!(
            captured_body(None, true).as_deref(),
            Some("Copied to clipboard")
        );
        assert_eq!(captured_body(None, false), None);
    }

    #[test]
    fn markup_escape_runs_ampersand_first() {
        assert_eq!(
            escape_markup("a & <b> &amp;"),
            "a &amp; &lt;b&gt; &amp;amp;"
        );
    }

    #[test]
    fn dismissal_requires_our_id_and_reason_two() {
        let closed = |id: u32, reason: u32| {
            Message::new_signal(NOTIFY_PATH, NOTIFY_NAME, "NotificationClosed")
                .expect("valid signal")
                .append2(id, reason)
        };
        assert!(is_dismissal(&closed(7, 2), 7));
        assert!(!is_dismissal(&closed(7, 3), 7)); // closed by CloseNotification
        assert!(!is_dismissal(&closed(8, 2), 7)); // another notification
        assert!(!is_dismissal(
            &signal(7, "stop", NOTIFY_NAME, "ActionInvoked"),
            7
        ));
    }
}
