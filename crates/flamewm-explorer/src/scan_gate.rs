//! Cooperative pause and cancel for background scans that only feed the display (recursive folder
//! size, filename search). A covered window parks its scans between directory entries; an uncover
//! wakes them; a cancel wakes parked scans and ends them. No polling: parked threads sleep on a
//! `Condvar` and are notified by `set_paused(false)` or `cancel()`.
//!
//! Lock order and lost wakeups: `paused` and `cancelled` are written only while holding `lock`, and a
//! scan checks them while holding `lock` before it waits. A writer therefore either happens before the
//! scan's check (the scan sees the new state and never waits) or after the scan is already inside
//! `wait` (the notify reaches it). The unlocked fast path only reads the atomics.
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

#[derive(Debug, Default)]
pub struct ScanGate {
    paused: AtomicBool,
    cancelled: AtomicBool,
    lock: Mutex<()>,
    wake: Condvar,
}

impl ScanGate {
    #[must_use]
    pub fn new(paused: bool) -> Self {
        Self {
            paused: AtomicBool::new(paused),
            cancelled: AtomicBool::new(false),
            lock: Mutex::new(()),
            wake: Condvar::new(),
        }
    }

    /// Parks (`true`) or resumes (`false`) the scan. Resuming wakes every parked walker.
    pub fn set_paused(&self, paused: bool) {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.paused.store(paused, Ordering::Release);
        if !paused {
            self.wake.notify_all();
        }
    }

    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    /// Ends the scan for good and wakes any parked walker so it can return.
    pub fn cancel(&self) {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.cancelled.store(true, Ordering::Release);
        self.wake.notify_all();
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Called by a walker between entries. Returns immediately when running (one relaxed-cost atomic
    /// load). While paused it blocks until resumed or cancelled. Returns `true` when the scan was
    /// cancelled and the walker must stop; progress held by the caller is untouched either way.
    pub fn park(&self) -> bool {
        if self.is_cancelled() {
            return true;
        }
        if !self.paused.load(Ordering::Acquire) {
            return false;
        }
        let mut guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        while self.paused.load(Ordering::Acquire) && !self.cancelled.load(Ordering::Acquire) {
            guard = self
                .wake
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
        drop(guard);
        self.is_cancelled()
    }
}

/// Owner of a background scan's gate on the UI side. Dropping it cancels the scan, so closing the
/// dialog that started it ends the walk without a separate cancel call.
#[derive(Debug)]
pub struct ScanOwner(Arc<ScanGate>);

impl ScanOwner {
    #[must_use]
    pub fn new(paused: bool) -> Self {
        Self(Arc::new(ScanGate::new(paused)))
    }

    /// Shared handle for the scanning thread.
    #[must_use]
    pub fn handle(&self) -> Arc<ScanGate> {
        Arc::clone(&self.0)
    }
}

impl Deref for ScanOwner {
    type Target = ScanGate;
    fn deref(&self) -> &ScanGate {
        &self.0
    }
}

impl Drop for ScanOwner {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn running_gate_never_parks() {
        let gate = ScanGate::new(false);
        assert!(!gate.park());
        assert!(!gate.is_paused());
    }

    #[test]
    fn resume_wakes_a_parked_walker_and_cancel_ends_it() {
        let gate = Arc::new(ScanGate::new(true));
        let (done_tx, done_rx) = mpsc::channel();
        let worker = Arc::clone(&gate);
        thread::spawn(move || {
            let cancelled = worker.park();
            done_tx.send(cancelled).unwrap();
        });
        assert!(done_rx.recv_timeout(Duration::from_millis(50)).is_err());
        gate.set_paused(false);
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(false));

        gate.set_paused(true);
        let worker = Arc::clone(&gate);
        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            done_tx.send(worker.park()).unwrap();
        });
        assert!(done_rx.recv_timeout(Duration::from_millis(50)).is_err());
        gate.cancel();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(true));
    }

    #[test]
    fn dropping_the_owner_cancels_the_scan() {
        let owner = ScanOwner::new(true);
        let handle = owner.handle();
        drop(owner);
        assert!(handle.is_cancelled());
        assert!(handle.park());
    }
}
