//! Bounded background probe for blocking filesystem or child-process work.
//!
//! The UI thread never runs a probe. One probe is in flight at a time: requests that arrive
//! while it runs coalesce into a single rerun that starts when it lands. Results carry the
//! generation they were requested for, so a result that a later request or `cancel` superseded
//! is dropped. A stuck probe (dead mount, hung driver) therefore holds one thread and never
//! accumulates more. Callers keep their own last-good snapshot and only replace it with a
//! successful value, so a transient failure never empties a view.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use crate::file_chooser::publish_background_completion;

type Probe<T> = Arc<dyn Fn() -> T + Send + Sync>;

/// Reason reported when a queued rerun cannot start its worker thread.
const SPAWN_FAILED: &str = "could not start a worker thread";
/// Reason reported when the worker thread ends (panics) without sending a result.
const ENDED_WITHOUT_RESULT: &str = "the probe ended without a result";

pub(crate) struct ProbeWorker<T: Send + 'static> {
    name: &'static str,
    probe: Probe<T>,
    /// Generation of the newest request. Results for any other generation are stale.
    generation: u64,
    /// Receiver of the single running probe, `None` when idle.
    in_flight: Option<Receiver<(u64, T)>>,
    /// A request arrived while a probe ran; it starts when that probe lands.
    rerun: bool,
}

impl<T: Send + 'static> ProbeWorker<T> {
    pub(crate) fn new(name: &'static str, probe: impl Fn() -> T + Send + Sync + 'static) -> Self {
        Self {
            name,
            probe: Arc::new(probe),
            generation: 0,
            in_flight: None,
            rerun: false,
        }
    }

    /// Requests a fresh probe. Returns `false` only when no worker thread could be started, so
    /// the caller can show that instead of waiting forever.
    pub(crate) fn request(&mut self) -> bool {
        self.generation = self.generation.wrapping_add(1);
        if self.in_flight.is_some() {
            self.rerun = true;
            return true;
        }
        self.spawn()
    }

    /// Drops any pending or running result. The next `request` starts clean.
    pub(crate) fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.rerun = false;
    }

    /// Whether a probe is running or queued and no result has been taken yet.
    #[cfg(test)]
    pub(crate) fn is_busy(&self) -> bool {
        self.in_flight.is_some() || self.rerun
    }

    /// Returns the finished result of the newest generation once, or `None` while running.
    /// `Some(Err(reason))` means the probe produced no value and nothing is running for it: the
    /// worker died, or a queued rerun could not start. The caller leaves its loading state and
    /// keeps its last-good value.
    pub(crate) fn poll(&mut self) -> Option<Result<T, &'static str>> {
        let landed = self.in_flight.as_ref()?.try_recv();
        let outcome = match landed {
            Ok((generation, value)) => (generation == self.generation).then_some(Ok(value)),
            Err(TryRecvError::Empty) => return None,
            // The worker died without a result (it panicked).
            Err(TryRecvError::Disconnected) => Some(Err(ENDED_WITHOUT_RESULT)),
        };
        self.in_flight = None;
        if std::mem::take(&mut self.rerun) {
            // The queued request covers the newest generation, so `outcome` is superseded.
            return self.start_rerun();
        }
        outcome
    }

    /// Starts the queued rerun. A failed spawn is reported instead of leaving the caller waiting.
    fn start_rerun(&mut self) -> Option<Result<T, &'static str>> {
        if self.spawn() {
            None
        } else {
            Some(Err(SPAWN_FAILED))
        }
    }

    fn spawn(&mut self) -> bool {
        let (tx, receiver) = mpsc::channel();
        let probe = Arc::clone(&self.probe);
        let generation = self.generation;
        let spawned = std::thread::Builder::new()
            .name(self.name.to_owned())
            .spawn(move || publish_background_completion(&tx, (generation, probe())));
        match spawned {
            Ok(_) => {
                self.in_flight = Some(receiver);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    fn wait_for<T: Send + 'static>(worker: &mut ProbeWorker<T>) -> Option<Result<T, &'static str>> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(value) = worker.poll() {
                return Some(value);
            }
            if !worker.is_busy() {
                return None;
            }
            std::thread::yield_now();
        }
        None
    }

    #[test]
    fn delivers_the_result_of_the_latest_request() {
        let mut worker = ProbeWorker::new("probe-test", || 7_u32);
        assert!(worker.request());
        assert_eq!(wait_for(&mut worker), Some(Ok(7)));
        assert!(!worker.is_busy());
    }

    #[test]
    fn requests_while_running_coalesce_into_one_rerun() {
        let calls = Arc::new(Mutex::new(0_u32));
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let counter = Arc::clone(&calls);
        let mut worker = ProbeWorker::new("probe-test", move || {
            let mut count = counter.lock().unwrap();
            *count += 1;
            let value = *count;
            drop(count);
            if value == 1 {
                let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(5));
            }
            value
        });
        assert!(worker.request());
        assert!(worker.request());
        assert!(worker.request());
        let _ = release.send(());
        // The first (stale) result is dropped; exactly one rerun then delivers.
        assert_eq!(wait_for(&mut worker), Some(Ok(2)));
        assert_eq!(*calls.lock().unwrap(), 2);
        assert!(!worker.is_busy());
    }

    #[test]
    fn cancel_drops_a_superseded_result() {
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let mut worker = ProbeWorker::new("probe-test", move || {
            let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(5));
            1_u32
        });
        assert!(worker.request());
        worker.cancel();
        let _ = release.send(());
        assert_eq!(wait_for(&mut worker), None);
    }

    #[test]
    fn a_panicking_probe_reports_a_failure_and_the_next_request_runs() {
        let fail = Arc::new(Mutex::new(true));
        let flag = Arc::clone(&fail);
        let mut worker = ProbeWorker::new("probe-test", move || {
            assert!(
                !std::mem::replace(&mut *flag.lock().unwrap(), false),
                "probe failed"
            );
            5_u32
        });
        assert!(worker.request());
        assert_eq!(
            wait_for(&mut worker),
            Some(Err(ENDED_WITHOUT_RESULT)),
            "a dead probe must not leave the caller waiting"
        );
        assert!(!worker.is_busy());
        assert!(worker.request());
        assert_eq!(wait_for(&mut worker), Some(Ok(5)));
    }
}
