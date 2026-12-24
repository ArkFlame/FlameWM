//! Runs an application launch off the caller's thread and tells the user when it fails.
//!
//! A launch can take a moment (a slow spawn, a locked `KWallet` for an app that asks for it), so
//! callers that must keep servicing events (the WM reactor, the finder's UI thread) hand the
//! finished launch job here. Nobody joins
//! the worker, so a failure is posted to the session's freedesktop notification server as well as
//! logged.

use std::time::Duration;

use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_dbus_reactor::{
    BusKind, BusPump, Message, MessageItemArray, MessageItemDict, Signature,
};

const NOTIFY_NAME: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFY_MEMBER: &str = "Notify";
const APP_NAME: &str = "FlameWM";
const FAILURE_SUMMARY: &str = "Application did not start";
/// Bounds the notification round trip. The worker is detached, so only the notice can be late.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// Long enough to read an unlock instruction; the notification server expires it after this.
const EXPIRE_MS: i32 = 10_000;

/// Runs `launch` on a detached thread and returns once that thread has started. A failure from
/// `launch` is logged and posted as a notification, because no caller waits for the thread.
pub fn run_launch_in_background(
    launch: impl FnOnce() -> FlameResult<()> + Send + 'static,
) -> FlameResult<()> {
    spawn_launch(launch, post_failure_notice)
}

/// `run_launch_in_background` with an injectable failure sink, so tests need no session bus.
fn spawn_launch(
    launch: impl FnOnce() -> FlameResult<()> + Send + 'static,
    report_failure: impl FnOnce(&str) + Send + 'static,
) -> FlameResult<()> {
    std::thread::Builder::new()
        .name("flamewm-app-launch".to_owned())
        .spawn(move || {
            if let Err(error) = launch() {
                eprintln!("flamewm-applications: application launch failed: {error}");
                report_failure(&error.message);
            }
        })
        .map(|_| ())
        .map_err(|error| {
            FlameError::new(
                ErrorCode::IoFailure,
                format!("start application launch worker: {error}"),
            )
        })
}

/// Blocking: call only from a worker thread. Failures are logged, not returned, because nothing
/// is left to report them to.
fn post_failure_notice(reason: &str) {
    let pump = match BusPump::connect(BusKind::Session) {
        Ok(pump) => pump,
        Err(error) => {
            eprintln!("flamewm-applications: no session bus for launch notice: {error}");
            return;
        }
    };
    let message = match notify_message(FAILURE_SUMMARY, reason) {
        Ok(message) => message,
        Err(error) => {
            eprintln!("flamewm-applications: launch notice not sent: {error}");
            return;
        }
    };
    if let Err(error) = pump.send_with_reply(message, REPLY_TIMEOUT) {
        eprintln!("flamewm-applications: launch notice not delivered: {error}");
    }
}

/// `org.freedesktop.Notifications.Notify` with no actions and no hints. The server's reply
/// carries a notification id that nothing here needs, so the reply is discarded.
fn notify_message(summary: &str, body: &str) -> Result<Message, String> {
    let actions = MessageItemArray::new(
        Vec::new(),
        Signature::new("as").expect("valid action signature"),
    )
    .map_err(|error| format!("invalid action array: {error:?}"))?;
    let hints = MessageItemDict::new(
        Vec::new(),
        Signature::new("s").expect("valid hint key signature"),
        Signature::new("v").expect("valid hint value signature"),
    )
    .map_err(|error| format!("invalid hint dict: {error:?}"))?;
    Ok(
        Message::new_method_call(NOTIFY_NAME, NOTIFY_PATH, NOTIFY_NAME, NOTIFY_MEMBER)?
            .append1(APP_NAME)
            .append1(0_u32)
            .append1("")
            .append1(summary)
            .append1(body)
            .append1(actions)
            .append1(hints)
            .append1(EXPIRE_MS),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_dbus_reactor::MessageItem;

    #[test]
    fn failure_notice_carries_the_freedesktop_notify_arguments() {
        let message = notify_message(FAILURE_SUMMARY, "KWallet 6 is locked").expect("valid call");
        let mut args = message.iter_init();
        assert_eq!(args.get::<&str>(), Some("FlameWM"));
        assert!(args.next());
        assert_eq!(args.get::<u32>(), Some(0));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some(""));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some("Application did not start"));
        assert!(args.next());
        assert_eq!(args.get::<&str>(), Some("KWallet 6 is locked"));
        assert!(args.next());
        assert_eq!(args.get::<Vec<String>>(), Some(Vec::new()));
        assert!(args.next());
        let MessageItem::Dict(hints) = args.get::<MessageItem>().expect("a{sv} hints") else {
            panic!("hints must be a dict");
        };
        assert!(hints.is_empty());
        assert!(args.next());
        assert_eq!(args.get::<i32>(), Some(EXPIRE_MS));
        assert!(!args.next(), "Notify has exactly eight arguments");
    }

    #[test]
    fn background_job_runs_off_the_caller_thread() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let caller = std::thread::current().id();
        run_launch_in_background(move || {
            sender
                .send(std::thread::current().id())
                .expect("test receiver is alive");
            Ok(())
        })
        .expect("worker starts");
        let worker = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("job ran");
        assert_ne!(worker, caller);
    }

    #[test]
    fn failed_launch_is_reported_from_the_worker() {
        // A locked wallet fails on the worker after the caller has already returned Ok.
        let (sender, receiver) = std::sync::mpsc::channel();
        spawn_launch(
            || Err(FlameError::unavailable("wallet locked")),
            move |reason| {
                sender
                    .send(reason.to_owned())
                    .expect("test receiver is alive");
            },
        )
        .expect("worker starts");
        let reason = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("failure is reported");
        assert_eq!(reason, "wallet locked");
    }
}
