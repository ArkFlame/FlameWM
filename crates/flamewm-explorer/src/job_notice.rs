//! Desktop notice for a running file operation: one freedesktop notification that carries the job's
//! percent in the `value` hint and offers a Cancel action. Updates replace it in place, and closing
//! it ends the notice. The explorer talks to the notification service directly over the session bus
//! (no `notify-send` child), as the screenshot client does. A Cancel click reaches the UI thread
//! through the `on_cancel` callback; this module never touches the job itself.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_dbus_reactor::{
    BusKind, BusPump, Message, MessageDisposition, MessageItem, MessageType, NotifyRequest,
};

use crate::progress::Snapshot;

const NOTIFY_NAME: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const APP_NAME: &str = "FlameWM Explorer";
/// Action key echoed back on `ActionInvoked`.
pub const CANCEL_KEY: &str = "cancel";
const CANCEL_LABEL: &str = "Cancel";
/// Summary of the notice. Updates repeat it, so the daemon never re-titles the notice.
pub const TITLE: &str = "File operation in progress";
/// A job that finishes sooner than this never shows a notice, so a quick paste does not flash one.
pub const SHOW_AFTER: Duration = Duration::from_secs(1);
/// Minimum spacing between two updates of a shown notice.
pub const UPDATE_INTERVAL: Duration = Duration::from_secs(1);
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// Upper bound on the wait for the reader to report the notification id: the two bounded replies
/// (`AddMatch`, `Notify`) plus a small allowance for `BusPump::connect`, which has no timeout.
const READY_TIMEOUT: Duration = Duration::from_millis(4_500);
/// Bound on draining queued writes after an update or close on the UI thread. A healthy bus drains
/// in one write; the bound only caps a stalled daemon.
const FLUSH_TIMEOUT: Duration = Duration::from_millis(20);
/// Longest single bus wait. `libdbus` takes milliseconds in an `int`, so `i32::MAX` is the largest
/// value that is not a sentinel. The reader wakes only for bus traffic.
const WAIT_FOREVER: Duration = Duration::from_millis(i32::MAX as u64);

/// Called on the reader thread when Cancel is invoked. The UI side forwards it to the UI thread.
pub type CancelFn = Box<dyn FnMut() + Send>;

/// What the UI holds for the running job: nothing yet, a wait before the first notice, a live
/// notice, or no notice for this job because the notification service is unreachable.
#[derive(Default)]
pub enum Slot {
    #[default]
    Idle,
    Waiting(Instant),
    Shown(JobNotice),
    Unavailable,
}

impl Slot {
    /// Feeds one determinate, unfinished snapshot of the running job. The notice is created once the
    /// job has run for `SHOW_AFTER`; `cancel` is only asked for then.
    pub fn observe(
        &mut self,
        snapshot: &Snapshot,
        now: Instant,
        cancel: impl FnOnce() -> Option<CancelFn>,
    ) {
        match self {
            Slot::Idle => *self = Slot::Waiting(now),
            Slot::Waiting(since) => {
                if now.duration_since(*since) >= SHOW_AFTER {
                    let notice =
                        cancel().and_then(|on_cancel| JobNotice::show(snapshot, now, on_cancel));
                    *self = match notice {
                        Some(notice) => Slot::Shown(notice),
                        None => Slot::Unavailable,
                    };
                }
            }
            Slot::Shown(notice) => notice.update(snapshot, now),
            Slot::Unavailable => {}
        }
    }

    /// The job finished or was cancelled. A shown notice closes when it is dropped here.
    pub fn end(&mut self) {
        *self = Slot::Idle;
    }
}

/// A live notice. The UI-side connection sends updates and the close; a reader thread owns its own
/// connection, receives `ActionInvoked` for Cancel and exits once the notice is closed.
pub struct JobNotice {
    pump: BusPump,
    id: u32,
    /// Set by the reader when the notice closes (our close, a user dismissal, or a lost connection).
    /// Once set, the UI sends nothing more for this notice.
    closed: Arc<AtomicBool>,
    /// Percent and time of the last update the bus accepted.
    shown: (u8, Instant),
}

impl JobNotice {
    /// Shows the notice and waits (bounded) for the daemon's id. `None` when the session bus or the
    /// notification service is unavailable.
    fn show(snapshot: &Snapshot, now: Instant, mut on_cancel: CancelFn) -> Option<Self> {
        let pump = BusPump::connect(BusKind::Session).ok()?;
        let closed = Arc::new(AtomicBool::new(false));
        let reader_closed = Arc::clone(&closed);
        let percent = snapshot.percent();
        let body = body_text(snapshot);
        // `BusPump` is confined to one thread, so the reader opens its own connection, registers the
        // signal match and creates the notice inside the thread, then reports the id back.
        let (ready_tx, ready_rx) = mpsc::sync_channel::<u32>(0);
        let _ = thread::spawn(move || {
            let opened = (|| {
                let bus = BusPump::connect(BusKind::Session).ok()?;
                bus.call(watch_call().ok()?, REPLY_TIMEOUT).ok()?;
                let reply = bus
                    .call(notify_message(0, percent, &body).ok()?, REPLY_TIMEOUT)
                    .ok();
                let id = notification_id(reply.as_ref())?;
                if ready_tx.send(id).is_err() {
                    // The caller gave up waiting and will never own this notice: close it here.
                    if let Ok(close) = close_call(id) {
                        let _ = bus.call(close, REPLY_TIMEOUT);
                    }
                    return None;
                }
                Some((bus, id))
            })();
            if let Some((bus, id)) = opened {
                listen(bus, id, &mut *on_cancel);
            }
            reader_closed.store(true, Ordering::Release);
        });
        let id = ready_rx.recv_timeout(READY_TIMEOUT).ok()?;
        Some(Self {
            pump,
            id,
            closed,
            shown: (percent, now),
        })
    }

    /// Refreshes the bar and body. Skipped when the percent is unchanged, within `UPDATE_INTERVAL`
    /// of the last accepted update, or after the notice closed.
    pub fn update(&mut self, snapshot: &Snapshot, now: Instant) {
        let percent = snapshot.percent();
        if self.closed.load(Ordering::Acquire) || !update_due(self.shown, percent, now) {
            return;
        }
        if let Ok(call) = notify_message(self.id, percent, &body_text(snapshot)) {
            self.send(no_reply(call));
            self.shown = (percent, now);
        }
    }

    /// Queues one fire-and-forget call and drains it to the socket. A failed send is dropped: a
    /// missing bar update is not worth an error path on the UI thread.
    fn send(&self, call: Message) {
        if self.pump.send(call).is_ok() {
            let _ = self.pump.flush_outgoing(FLUSH_TIMEOUT);
        }
    }
}

impl Drop for JobNotice {
    fn drop(&mut self) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        // The notification service then reports `NotificationClosed`, which ends the reader.
        if let Ok(close) = close_call(self.id) {
            self.send(no_reply(close));
        }
    }
}

/// True when an update with this percent should reach the bus now.
#[must_use]
fn update_due(shown: (u8, Instant), percent: u8, now: Instant) -> bool {
    let (last_percent, at) = shown;
    percent != last_percent && now.duration_since(at) >= UPDATE_INTERVAL
}

/// Owns the reader connection until the notice closes. A Cancel click calls `on_cancel`; the
/// `NotificationClosed` for our id (our own close, a dismissal, or a daemon restart) ends the loop.
fn listen(bus: BusPump, id: u32, on_cancel: &mut dyn FnMut()) {
    loop {
        if bus.wait_ready(WAIT_FOREVER).is_err() {
            return;
        }
        let mut closed = false;
        let dispatched = bus.on_ready(|message| {
            if is_cancel_action(message, id) {
                on_cancel();
                MessageDisposition::Handled
            } else if is_closed(message, id) {
                closed = true;
                MessageDisposition::Handled
            } else {
                MessageDisposition::Unhandled
            }
        });
        if dispatched.is_err() || closed {
            return;
        }
    }
}

/// `ActionInvoked` for our id with the Cancel key.
fn is_cancel_action(message: &Message, id: u32) -> bool {
    message.msg_type() == MessageType::Signal
        && message
            .interface()
            .is_some_and(|iface| &*iface == NOTIFY_NAME)
        && message
            .member()
            .is_some_and(|member| &*member == "ActionInvoked")
        && message
            .read2::<u32, &str>()
            .is_ok_and(|(invoked, key)| invoked == id && key == CANCEL_KEY)
}

/// `NotificationClosed` for our id, whatever the reason.
fn is_closed(message: &Message, id: u32) -> bool {
    message.msg_type() == MessageType::Signal
        && message
            .interface()
            .is_some_and(|iface| &*iface == NOTIFY_NAME)
        && message
            .member()
            .is_some_and(|member| &*member == "NotificationClosed")
        && message
            .read2::<u32, u32>()
            .is_ok_and(|(closed, _reason)| closed == id)
}

fn notification_id(reply: Option<&Message>) -> Option<u32> {
    reply.and_then(|reply| reply.read1::<u32>().ok())
}

/// Two-line body: the entry being worked on with its percent, then the byte counters.
fn body_text(snapshot: &Snapshot) -> String {
    let mut body = escape_markup(&snapshot.label());
    let bytes = snapshot.bytes_text();
    if !bytes.is_empty() {
        body.push('\n');
        body.push_str(&escape_markup(&bytes));
    }
    body
}

/// Escapes the characters a notification daemon reads as markup. `&` goes first so the entities
/// added for `<` and `>` are not escaped a second time.
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `Notify` with the Cancel action and the percent in the `value` hint. `replaces` is 0 for a new
/// notice and the shown id for an update.
fn notify_message(replaces: u32, percent: u8, body: &str) -> Result<Message, String> {
    NotifyRequest {
        app_name: APP_NAME,
        replaces_id: replaces,
        summary: TITLE,
        body,
        actions: &[CANCEL_KEY, CANCEL_LABEL],
        hints: vec![
            ("value", MessageItem::Int32(i32::from(percent))),
            ("category", MessageItem::Str("transfer".to_owned())),
        ],
        expire_ms: 0,
    }
    .into_message()
}

fn close_call(id: u32) -> Result<Message, String> {
    Ok(
        Message::new_method_call(NOTIFY_NAME, NOTIFY_PATH, NOTIFY_NAME, "CloseNotification")?
            .append1(id),
    )
}

/// Match rule for the daemon's own signals. The sender is the well-known name, which the bus
/// resolves to the daemon's unique owner, so a peer cannot inject a Cancel.
fn watch_call() -> Result<Message, String> {
    Ok(
        Message::new_method_call(DBUS_NAME, DBUS_PATH, DBUS_NAME, "AddMatch")?.append1(
            "type='signal',sender='org.freedesktop.Notifications',interface='org.freedesktop.Notifications'",
        ),
    )
}

/// Marks a call as fire-and-forget so the daemon sends no reply that would pile up unread.
fn no_reply(mut call: Message) -> Message {
    call.set_no_reply(true);
    call
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobId, JobState};

    fn signal(id: u32, key: &str, interface: &str, member: &str) -> Message {
        Message::new_signal(NOTIFY_PATH, interface, member)
            .expect("valid signal")
            .append2(id, key)
    }

    fn snapshot(state: JobState, done: u64, total: u64) -> Snapshot {
        Snapshot {
            job: JobId(1),
            state,
            bytes_done: done,
            bytes_total: total,
            items_done: 0,
            items_total: 0,
            current: Some("photo.raw".to_owned()),
        }
    }

    #[test]
    fn cancel_action_needs_our_id_key_and_member() {
        assert!(is_cancel_action(
            &signal(7, CANCEL_KEY, NOTIFY_NAME, "ActionInvoked"),
            7
        ));
        assert!(!is_cancel_action(
            &signal(8, CANCEL_KEY, NOTIFY_NAME, "ActionInvoked"),
            7
        ));
        assert!(!is_cancel_action(
            &signal(7, "stop", NOTIFY_NAME, "ActionInvoked"),
            7
        ));
        assert!(!is_cancel_action(
            &signal(7, CANCEL_KEY, NOTIFY_NAME, "NotificationClosed"),
            7
        ));
        assert!(!is_cancel_action(
            &signal(7, CANCEL_KEY, "org.example.Other", "ActionInvoked"),
            7
        ));
    }

    #[test]
    fn closed_signal_for_our_id_ends_the_reader_whatever_the_reason() {
        let closed = Message::new_signal(NOTIFY_PATH, NOTIFY_NAME, "NotificationClosed")
            .expect("valid signal")
            .append2(7_u32, 2_u32);
        assert!(is_closed(&closed, 7));
        assert!(!is_closed(&closed, 8));
        assert!(!is_cancel_action(&closed, 7));
    }

    #[test]
    fn body_is_escaped_and_carries_byte_counters() {
        let mut snap = snapshot(JobState::Running, 512, 1024);
        snap.current = Some("a&b<c>.txt".to_owned());
        let body = body_text(&snap);
        assert!(body.starts_with("50% · a&amp;b&lt;c&gt;.txt\n"), "{body}");
        assert!(body.contains(" of "), "{body}");
        let bare = snapshot(JobState::Queued, 0, 0);
        assert_eq!(body_text(&bare), "0% · Waiting");
    }

    #[test]
    fn update_waits_for_a_changed_percent_and_the_interval() {
        let start = Instant::now();
        assert!(!update_due((40, start), 40, start + UPDATE_INTERVAL));
        assert!(!update_due(
            (40, start),
            41,
            start + Duration::from_millis(999)
        ));
        assert!(update_due((40, start), 41, start + UPDATE_INTERVAL));
    }

    #[test]
    fn slot_waits_before_showing_and_ends_idle() {
        let start = Instant::now();
        let mut slot = Slot::default();
        let running = snapshot(JobState::Running, 10, 100);
        slot.observe(&running, start, || None);
        assert!(matches!(slot, Slot::Waiting(_)));
        // Before SHOW_AFTER the cancel factory is not asked and nothing is shown.
        slot.observe(&running, start + Duration::from_millis(500), || {
            panic!("no notice before SHOW_AFTER")
        });
        assert!(matches!(slot, Slot::Waiting(_)));
        // With no way to reach the UI thread the job shows no notice, and it stays that way.
        slot.observe(&running, start + SHOW_AFTER, || None);
        assert!(matches!(slot, Slot::Unavailable));
        slot.observe(&running, start + SHOW_AFTER * 2, || {
            panic!("an unavailable job is not retried")
        });
        assert!(matches!(slot, Slot::Unavailable));
        slot.end();
        assert!(matches!(slot, Slot::Idle));
    }
}
