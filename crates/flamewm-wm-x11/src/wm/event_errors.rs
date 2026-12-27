//! Which errors from one event or per-turn effect end the window manager, and how survived ones
//! are logged.
//!
//! One policy covers every place the loop runs X requests (event dispatch, per-turn repaints and
//! ticks). An X request fails with an `X11Error` when the server rejects it: its target was
//! destroyed, or an argument no longer fits the current state. The fault belongs to that one step,
//! so the session continues and the error is logged. A lost connection (`ConnectionError`) cannot
//! be continued and still ends the WM, and so does `IdsExhausted`, which reports an exhausted
//! resource id space rather than one rejected request. Release builds use `panic = "abort"`, so a
//! WM exit is never a recoverable unwind: the only exits are the ones listed here.

use std::cell::RefCell;
use std::fmt::Display;
use std::time::{Duration, Instant};

use x11rb::errors::{ReplyError, ReplyOrIdError};

/// Smallest gap between two written survived-error lines on one thread.
pub(super) const SURVIVED_ERROR_LOG_INTERVAL: Duration = Duration::from_secs(10);

/// What the event loop does with an error returned by one event's handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ErrorFate {
    /// Log it (rate limited) and keep running.
    Survive,
    /// Propagate it: the window manager cannot continue.
    Fatal,
}

/// Fate of an error that a per-event handler returned.
pub(super) fn event_error_fate(error: &ReplyOrIdError) -> ErrorFate {
    match error {
        ReplyOrIdError::X11Error(_) => ErrorFate::Survive,
        ReplyOrIdError::ConnectionError(_) | ReplyOrIdError::IdsExhausted => ErrorFate::Fatal,
    }
}

/// Fate of an error that a per-turn request (a repaint or a timer tick) returned. Same policy as
/// [`event_error_fate`]: only a protocol error is survived.
pub(super) fn reply_error_fate(error: &ReplyError) -> ErrorFate {
    match error {
        ReplyError::X11Error(_) => ErrorFate::Survive,
        ReplyError::ConnectionError(_) => ErrorFate::Fatal,
    }
}

/// Applies one step's fate: a survived error is logged (rate limited) and becomes `Ok`, a fatal one
/// is returned unchanged for the caller to propagate. `context` names the step in the log line.
pub(super) fn survive_or_propagate<E: Display>(
    context: &str,
    result: Result<(), E>,
    fate: fn(&E) -> ErrorFate,
) -> Result<(), E> {
    match result {
        Err(error) if fate(&error) == ErrorFate::Survive => {
            log_survived_error(context, &error);
            Ok(())
        }
        other => other,
    }
}

/// Rate limit for survived-error lines. The first error is written at once, then at most one line
/// per [`SURVIVED_ERROR_LOG_INTERVAL`]. Errors in between are counted and reported with the next line.
#[derive(Debug, Default)]
pub(super) struct SurvivedErrorLog {
    last_written: Option<Instant>,
    suppressed: u64,
}

impl SurvivedErrorLog {
    /// Records one survived error at `now`. Returns `Some(count)` when a line must be written, where
    /// `count` is the number of errors suppressed since the previous line.
    pub(super) fn admit(&mut self, now: Instant) -> Option<u64> {
        let due = self
            .last_written
            .is_none_or(|last| now.saturating_duration_since(last) >= SURVIVED_ERROR_LOG_INTERVAL);
        if !due {
            self.suppressed = self.suppressed.saturating_add(1);
            return None;
        }
        self.last_written = Some(now);
        Some(std::mem::take(&mut self.suppressed))
    }
}

thread_local! {
    static SURVIVED_ERRORS: RefCell<SurvivedErrorLog> = RefCell::new(SurvivedErrorLog::default());
}

/// Writes a survived X error, rate limited per thread. `context` names the place it was survived.
pub(super) fn log_survived_error<E: Display>(context: &str, error: &E) {
    let now = Instant::now();
    let Some(suppressed) = SURVIVED_ERRORS.with_borrow_mut(|log| log.admit(now)) else {
        return;
    };
    eprintln!("flamewm: survived X error in {context}: {error} ({suppressed} similar suppressed)");
}

#[cfg(test)]
mod tests {
    use super::{
        ErrorFate, SURVIVED_ERROR_LOG_INTERVAL, SurvivedErrorLog, event_error_fate,
        reply_error_fate, survive_or_propagate,
    };
    use std::time::{Duration, Instant};
    use x11rb::errors::{ConnectionError, ReplyError, ReplyOrIdError};
    use x11rb::protocol::ErrorKind;
    use x11rb::x11_utils::X11Error;

    fn x11_error(kind: ErrorKind) -> ReplyOrIdError {
        ReplyOrIdError::X11Error(X11Error {
            error_kind: kind,
            error_code: 3,
            sequence: 1,
            bad_value: 0,
            minor_opcode: 0,
            major_opcode: 12,
            extension_name: None,
            request_name: Some("ConfigureWindow"),
        })
    }

    #[test]
    fn every_x_protocol_error_is_survived() {
        // Destroyed-window kinds and the kinds a live window can also raise (bad value, access,
        // request) all keep the WM running. Classification does not depend on the kind.
        for kind in [
            ErrorKind::Window,
            ErrorKind::Drawable,
            ErrorKind::Match,
            ErrorKind::Value,
            ErrorKind::Access,
            ErrorKind::Request,
            ErrorKind::Atom,
        ] {
            assert_eq!(
                event_error_fate(&x11_error(kind)),
                ErrorFate::Survive,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn lost_connection_and_exhausted_ids_stay_fatal() {
        assert_eq!(
            event_error_fate(&ReplyOrIdError::ConnectionError(
                ConnectionError::UnknownError
            )),
            ErrorFate::Fatal
        );
        assert_eq!(
            event_error_fate(&ReplyOrIdError::ConnectionError(ConnectionError::IoError(
                std::io::Error::new(std::io::ErrorKind::BrokenPipe, "x11 socket closed")
            ))),
            ErrorFate::Fatal
        );
        assert_eq!(
            event_error_fate(&ReplyOrIdError::IdsExhausted),
            ErrorFate::Fatal
        );
    }

    #[test]
    fn per_turn_requests_share_the_event_policy() {
        // Every protocol error is survived on the per-turn path too; only a lost connection
        // ends the WM.
        let reply_x11 = |kind: ErrorKind| {
            ReplyError::X11Error(X11Error {
                error_kind: kind,
                error_code: 3,
                sequence: 1,
                bad_value: 0,
                minor_opcode: 0,
                major_opcode: 12,
                extension_name: None,
                request_name: Some("ConfigureWindow"),
            })
        };
        for kind in [
            ErrorKind::Window,
            ErrorKind::Drawable,
            ErrorKind::Match,
            ErrorKind::Value,
            ErrorKind::Access,
            ErrorKind::Request,
        ] {
            assert_eq!(reply_error_fate(&reply_x11(kind)), ErrorFate::Survive);
        }
        assert_eq!(
            reply_error_fate(&ReplyError::ConnectionError(ConnectionError::UnknownError)),
            ErrorFate::Fatal
        );
    }

    #[test]
    fn survive_or_propagate_settles_each_step_by_fate() {
        // A survived X error becomes Ok (and is logged); a lost connection comes back as the error.
        assert!(
            survive_or_propagate(
                "test step",
                Err(x11_error(ErrorKind::Value)),
                event_error_fate
            )
            .is_ok()
        );
        assert!(
            survive_or_propagate(
                "test step",
                Err(ReplyOrIdError::ConnectionError(
                    ConnectionError::UnknownError
                )),
                event_error_fate
            )
            .is_err()
        );
        assert!(
            survive_or_propagate(
                "test step",
                Err(ReplyOrIdError::IdsExhausted),
                event_error_fate
            )
            .is_err()
        );
        assert!(survive_or_propagate("test step", Ok(()), event_error_fate).is_ok());
    }

    #[test]
    fn first_survived_error_is_written_at_once() {
        let mut log = SurvivedErrorLog::default();
        assert_eq!(log.admit(Instant::now()), Some(0));
    }

    #[test]
    fn repeats_inside_the_interval_are_counted_not_written() {
        let start = Instant::now();
        let mut log = SurvivedErrorLog::default();
        assert_eq!(log.admit(start), Some(0));
        assert_eq!(log.admit(start), None);
        assert_eq!(log.admit(start + Duration::from_millis(1)), None);
        let just_before = (start + SURVIVED_ERROR_LOG_INTERVAL)
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert_eq!(log.admit(just_before), None);
    }

    #[test]
    fn next_line_reports_how_many_were_suppressed() {
        let start = Instant::now();
        let mut log = SurvivedErrorLog::default();
        assert_eq!(log.admit(start), Some(0));
        for step in 1..=3 {
            assert_eq!(log.admit(start + Duration::from_millis(step)), None);
        }
        assert_eq!(log.admit(start + SURVIVED_ERROR_LOG_INTERVAL), Some(3));
        // The counter restarts with the written line.
        assert_eq!(log.admit(start + SURVIVED_ERROR_LOG_INTERVAL * 2), Some(0));
    }
}
