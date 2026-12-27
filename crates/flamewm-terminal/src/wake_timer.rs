//! One-shot wake deadlines on a single timer thread. The thread starts on the first arm, blocks without a timeout while
//! nothing is armed (an idle terminal has no timer wakeups), and writes one wake byte per pass over the deadlines that
//! have come due. It ends when its `WakeTimer` is dropped.
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Instant;

/// Deadlines not yet passed, earliest first. Holds no clock: callers pass `now`, so the rules are tested without sleeping.
#[derive(Debug, Default)]
pub struct Deadlines {
    heap: BinaryHeap<Reverse<Instant>>,
}

impl Deadlines {
    pub fn push(&mut self, at: Instant) {
        self.heap.push(Reverse(at));
    }

    /// The earliest deadline still held, or `None` when nothing is armed.
    #[must_use]
    pub fn earliest(&self) -> Option<Instant> {
        self.heap.peek().map(|Reverse(at)| *at)
    }

    /// Drops every deadline at or before `now`. Returns whether any of them passed.
    #[must_use]
    pub fn pop_due(&mut self, now: Instant) -> bool {
        let mut passed = false;
        while self.heap.peek().is_some_and(|Reverse(at)| *at <= now) {
            self.heap.pop();
            passed = true;
        }
        passed
    }
}

/// Arms one-shot wakes on the wake socket through one timer thread, started by the first arm.
#[derive(Debug, Default)]
pub struct WakeTimer {
    requests: Option<Sender<Instant>>,
}

impl WakeTimer {
    /// Arranges one wake byte on `wake` at `at`, or at once when `at` has passed. Re-arming while the thread lives
    /// only adds a deadline. Returns `false` when no thread can deliver the wake, so the caller must not hold anything
    /// for it.
    #[must_use]
    pub fn arm(&mut self, at: Instant, wake: &UnixStream) -> bool {
        if let Some(requests) = &self.requests
            && requests.send(at).is_ok()
        {
            return true;
        }
        // The first arm, or a thread that has ended: start another one.
        self.requests = start(wake);
        self.requests
            .as_ref()
            .is_some_and(|requests| requests.send(at).is_ok())
    }
}

fn start(wake: &UnixStream) -> Option<Sender<Instant>> {
    let mut wake = wake.try_clone().ok()?;
    let (requests, pending) = mpsc::channel();
    std::thread::Builder::new()
        .name("flamewm-terminal-timer".into())
        .spawn(move || serve(&pending, &mut wake))
        .is_ok()
        .then_some(requests)
}

/// Serves deadlines until every sender is gone. Deadlines still pending then are dropped without a write, because the
/// reader of the wake socket goes away with the app.
fn serve(requests: &Receiver<Instant>, wake: &mut UnixStream) {
    let mut deadlines = Deadlines::default();
    loop {
        let received = match deadlines.earliest() {
            // Nothing armed: block until a request arrives, so an idle terminal never wakes.
            None => requests.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) => requests.recv_timeout(at.saturating_duration_since(Instant::now())),
        };
        match received {
            Ok(at) => deadlines.push(at),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        // One byte per pass, even when it covers several deadlines: the loop re-checks every deadline on wake.
        if deadlines.pop_due(Instant::now()) {
            let _ = wake.write_all(&[1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn nothing_armed_has_no_earliest_deadline() {
        assert_eq!(Deadlines::default().earliest(), None);
    }

    #[test]
    fn earliest_is_the_smallest_pushed_deadline() {
        let base = Instant::now();
        let mut deadlines = Deadlines::default();
        deadlines.push(base + Duration::from_millis(30));
        deadlines.push(base + Duration::from_millis(10));
        deadlines.push(base + Duration::from_millis(20));
        assert_eq!(deadlines.earliest(), Some(base + Duration::from_millis(10)));
    }

    #[test]
    fn pop_due_drops_every_passed_deadline_and_keeps_the_rest() {
        let base = Instant::now();
        let at = |millis: u64| base + Duration::from_millis(millis);
        let mut deadlines = Deadlines::default();
        for millis in [10, 20, 30] {
            deadlines.push(at(millis));
        }
        assert!(!deadlines.pop_due(at(5)), "nothing has passed yet");
        assert!(
            deadlines.pop_due(at(20)),
            "the deadlines at 10 and 20 passed"
        );
        assert_eq!(deadlines.earliest(), Some(at(30)));
        assert!(!deadlines.pop_due(at(25)));
        assert!(deadlines.pop_due(at(30)), "a deadline at `now` has passed");
        assert_eq!(deadlines.earliest(), None);
    }

    #[test]
    fn rearming_sooner_moves_the_earliest_deadline() {
        let base = Instant::now();
        let at = |millis: u64| base + Duration::from_millis(millis);
        let mut deadlines = Deadlines::default();
        deadlines.push(at(100));
        deadlines.push(at(50));
        assert_eq!(
            deadlines.earliest(),
            Some(at(50)),
            "the sooner arm is served first"
        );
        assert!(deadlines.pop_due(at(50)));
        assert_eq!(deadlines.earliest(), Some(at(100)));
    }
}
