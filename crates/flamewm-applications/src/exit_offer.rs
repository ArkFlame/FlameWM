//! The forced-exit offer that follows a cancelled exit. The cancel notice names the windows that stayed
//! open and carries one action, "Log out anyway" (or the matching power label). The compositor holds an
//! [`ExitOffer`] and polls it; a reader thread owns the notice on the session bus, receives its
//! `ActionInvoked`, and closes the notice when the offer ends. Only a choice made while the offer is
//! live counts (see [`session_exit::offer_step`]), so a notice left on screen never ends the session
//! later.
//!
//! The compositor never waits on the bus: [`ExitOffer::show`] starts the reader and returns at once.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_dbus_reactor::{
    BusKind, BusPump, Message, MessageDisposition, MessageType, NotifyRequest,
};

use crate::session_exit::{
    self, CLOSE_POLL, ExitAction, FORCE_KEY, FORCE_OFFER, FORCE_OFFER_EXPIRE_MS, OfferStep,
};

const NOTIFY_NAME: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const APP_NAME: &str = "FlameWM";
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// Gives every offer its own serial, so the poll of an older offer cannot act on a newer one.
static NEXT_SERIAL: AtomicU64 = AtomicU64::new(1);

/// A cancelled exit's forced-exit offer. Dropping it ends the offer; its reader then closes the notice.
#[derive(Debug)]
pub struct ExitOffer {
    action: ExitAction,
    serial: u64,
    /// When the cancel notice was shown. The reader and the compositor both measure the offer's life
    /// from this instant.
    opened: Instant,
    /// Set by the reader when the forced action is invoked on the notice.
    clicked: Arc<AtomicBool>,
    /// Set when the offer is dropped, so the reader closes the notice.
    ended: Arc<AtomicBool>,
}

/// What the reader thread needs to post the notice and watch it until it ends.
struct Reader {
    summary: String,
    body: String,
    action: ExitAction,
    opened: Instant,
    clicked: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
}

impl ExitOffer {
    /// Shows the cancel notice with the forced action and starts the thread that owns it. Returns None
    /// only when no thread can start; the plain cancel notice is then sent without the action.
    #[must_use]
    pub fn show(action: ExitAction, open: &[String]) -> Option<Self> {
        let (summary, body) = session_exit::cancelled_notice(action, open);
        let offer = Self {
            action,
            serial: NEXT_SERIAL.fetch_add(1, Ordering::Relaxed),
            opened: Instant::now(),
            clicked: Arc::new(AtomicBool::new(false)),
            ended: Arc::new(AtomicBool::new(false)),
        };
        let reader = Reader {
            summary: summary.clone(),
            body: body.clone(),
            action,
            opened: offer.opened,
            clicked: Arc::clone(&offer.clicked),
            ended: Arc::clone(&offer.ended),
        };
        match thread::Builder::new()
            .name("flamewm-exit-offer".into())
            .spawn(move || reader.run())
        {
            Ok(_) => Some(offer),
            Err(error) => {
                eprintln!("flamewm: {summary}: forced exit offer not started: {error}");
                session_exit::notify(&summary, &body);
                None
            }
        }
    }

    /// The action this offer ends the session with.
    #[must_use]
    pub fn action(&self) -> ExitAction {
        self.action
    }

    /// Identifies this offer among the ones a compositor has held.
    #[must_use]
    pub fn serial(&self) -> u64 {
        self.serial
    }

    /// What this offer decides now: commit, drop, or keep waiting.
    #[must_use]
    pub fn step(&self) -> OfferStep {
        session_exit::offer_step(self.clicked.load(Ordering::Acquire), self.opened.elapsed())
    }
}

impl Drop for ExitOffer {
    fn drop(&mut self) {
        // The reader notices within one poll and closes the notice.
        self.ended.store(true, Ordering::Release);
    }
}

impl Reader {
    /// Posts the notice, then waits on it until it is invoked, dismissed, expired or ended by the
    /// compositor. A notice that cannot be posted falls back to the plain cancel notice.
    fn run(self) {
        let Ok(bus) = BusPump::connect(BusKind::Session) else {
            self.fallback();
            return;
        };
        // The match is registered before the notice exists, so a quick click cannot slip past it.
        let (Ok(watch), Ok(notify)) = (
            watch_call(),
            notify_message(&self.summary, &self.body, self.action),
        ) else {
            self.fallback();
            return;
        };
        if bus.call(watch, REPLY_TIMEOUT).is_err() {
            self.fallback();
            return;
        }
        let Some(id) = bus
            .call(notify, REPLY_TIMEOUT)
            .ok()
            .and_then(|reply| reply.read1::<u32>().ok())
        else {
            self.fallback();
            return;
        };

        let mut server_closed = false;
        loop {
            if self.ended.load(Ordering::Acquire) || self.opened.elapsed() >= FORCE_OFFER {
                break;
            }
            if bus.wait_ready(CLOSE_POLL).is_err() {
                // The connection is gone, so the notice cannot be closed through it either.
                return;
            }
            let mut done = false;
            let dispatched = bus.on_ready(|message| {
                if is_force_action(message, id) {
                    self.clicked.store(true, Ordering::Release);
                    done = true;
                    MessageDisposition::Handled
                } else if is_closed(message, id) {
                    server_closed = true;
                    done = true;
                    MessageDisposition::Handled
                } else {
                    MessageDisposition::Unhandled
                }
            });
            if dispatched.is_err() || done {
                break;
            }
        }
        if !server_closed && let Ok(close) = close_call(id) {
            let _ = bus.call(close, REPLY_TIMEOUT);
        }
    }

    /// The plain cancel notice, for when the notice with its action cannot be posted.
    fn fallback(&self) {
        session_exit::notify(&self.summary, &self.body);
    }
}

/// `ActionInvoked` for our id with the forced-exit key.
fn is_force_action(message: &Message, id: u32) -> bool {
    message.msg_type() == MessageType::Signal
        && message
            .interface()
            .is_some_and(|iface| &*iface == NOTIFY_NAME)
        && message
            .member()
            .is_some_and(|member| &*member == "ActionInvoked")
        && message
            .read2::<u32, &str>()
            .is_ok_and(|(invoked, key)| invoked == id && key == FORCE_KEY)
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

/// `Notify` with the forced action and the offer's expiry. The notice is new (`replaces_id` 0) and the
/// daemon removes it when the offer's life ends.
fn notify_message(summary: &str, body: &str, action: ExitAction) -> Result<Message, String> {
    NotifyRequest {
        app_name: APP_NAME,
        replaces_id: 0,
        summary,
        body,
        actions: &[FORCE_KEY, action.force_label()],
        hints: Vec::new(),
        expire_ms: FORCE_OFFER_EXPIRE_MS,
    }
    .into_message()
}

fn close_call(id: u32) -> Result<Message, String> {
    Ok(
        Message::new_method_call(NOTIFY_NAME, NOTIFY_PATH, NOTIFY_NAME, "CloseNotification")?
            .append1(id),
    )
}

/// Match rule for the daemon's own signals. The sender is the well-known name, which the bus resolves
/// to the daemon's unique owner, so a peer cannot inject a click.
fn watch_call() -> Result<Message, String> {
    Ok(
        Message::new_method_call(DBUS_NAME, DBUS_PATH, DBUS_NAME, "AddMatch")?.append1(
            "type='signal',sender='org.freedesktop.Notifications',interface='org.freedesktop.Notifications'",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(id: u32, key: &str, interface: &str, member: &str) -> Message {
        Message::new_signal(NOTIFY_PATH, interface, member)
            .expect("valid signal")
            .append2(id, key)
    }

    #[test]
    fn dropping_an_offer_ends_it_so_its_reader_closes_the_notice() {
        let ended = Arc::new(AtomicBool::new(false));
        let offer = ExitOffer {
            action: ExitAction::Logout,
            serial: 1,
            opened: Instant::now(),
            clicked: Arc::new(AtomicBool::new(false)),
            ended: Arc::clone(&ended),
        };
        assert!(!ended.load(Ordering::Acquire));
        drop(offer);
        assert!(ended.load(Ordering::Acquire));
    }

    #[test]
    fn a_click_on_a_live_offer_forces_and_an_expired_one_does_not() {
        let live = ExitOffer {
            action: ExitAction::Logout,
            serial: 2,
            opened: Instant::now(),
            clicked: Arc::new(AtomicBool::new(true)),
            ended: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(live.step(), OfferStep::Force);
        assert_eq!(live.action(), ExitAction::Logout);

        let expired = ExitOffer {
            action: ExitAction::Logout,
            serial: 3,
            opened: Instant::now().checked_sub(FORCE_OFFER).unwrap(),
            clicked: Arc::new(AtomicBool::new(true)),
            ended: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(expired.step(), OfferStep::Expire);
    }

    #[test]
    fn only_the_forced_key_on_our_notice_counts_as_a_choice() {
        let ours = signal(7, FORCE_KEY, NOTIFY_NAME, "ActionInvoked");
        assert!(is_force_action(&ours, 7));
        assert!(!is_force_action(&ours, 8), "another notice's click");
        let other_key = signal(7, "default", NOTIFY_NAME, "ActionInvoked");
        assert!(!is_force_action(&other_key, 7));
        let impostor = signal(7, FORCE_KEY, "org.example.Other", "ActionInvoked");
        assert!(!is_force_action(&impostor, 7));
    }

    #[test]
    fn the_notice_carries_the_forced_action_and_its_expiry() {
        let message = notify_message(
            "Logout cancelled",
            "Notes did not close.",
            ExitAction::Logout,
        )
        .expect("valid call");
        let mut args = message.iter_init();
        assert_eq!(args.get::<&str>(), Some(APP_NAME));
        assert!(args.next());
        assert_eq!(args.get::<u32>(), Some(0));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some(""));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some("Logout cancelled"));
    }
}
