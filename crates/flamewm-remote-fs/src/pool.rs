//! Connection pool. ssh's `ControlMaster` holds the real socket; the pool decides when a
//! connection must be (re)established or re-verified, and evicts idle masters.

use crate::Error;
use crate::cancel::Cancel;
use crate::transport::ConnKey;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Transport operations the pool needs. Implemented by `SshConnector`; tests use fakes.
pub trait Connector: Send + Sync {
    fn establish(&self, key: &ConnKey) -> Result<(), Error>;
    fn is_alive(&self, key: &ConnKey) -> bool;
    fn close(&self, key: &ConnKey);
    /// Cancellation-aware variants. Defaults keep plain implementations working; the caller
    /// still checks `cancel` between phases, so a connector that ignores it can only delay
    /// cancellation until its current bounded step returns.
    fn establish_cancelled(&self, key: &ConnKey, cancel: &Cancel) -> Result<(), Error> {
        let _ = cancel;
        self.establish(key)
    }
    fn is_alive_cancelled(&self, key: &ConnKey, cancel: &Cancel) -> bool {
        let _ = cancel;
        self.is_alive(key)
    }
}

type Slots = HashMap<ConnKey, Slot>;

#[derive(Clone, Copy, Debug)]
struct Slot {
    /// Last successful liveness check. `None` for a placeholder created by [`Pool::hold`] before any
    /// master was established: it keeps the slot busy but never counts as verified.
    verified: Option<Instant>,
    used: Instant,
    /// Transfers streaming over this master. A busy slot is never evicted for idleness.
    busy: usize,
    /// Identity of this master. A lease releases only the slot it counted against, so a stale lease
    /// cannot release a newer master that was re-established under the same key.
    id: u64,
    /// The master is being closed outside the lock. Until that close finishes, nothing attaches to
    /// this key and nothing establishes under it, so the close cannot kill a fresh master.
    closing: bool,
}

/// Keeps a slot busy while a transfer streams over its master. Dropping it releases the slot and
/// restarts the idle clock from the release, so a long transfer is never cut by idle eviction.
#[must_use]
pub struct Lease<'a, C: Connector> {
    pool: &'a Pool<C>,
    key: ConnKey,
    /// Id of the slot this lease counted against. A drop releases only that slot.
    counted: u64,
}

pub struct Pool<C: Connector> {
    conn: C,
    slots: Mutex<Slots>,
    /// Woken when a close finishes, so callers waiting on a closing key can proceed.
    settled: Condvar,
    /// Source of [`Slot::id`] values; only read and advanced while `slots` is locked.
    next_slot_id: AtomicU64,
    /// Re-check liveness only after this interval since the last successful check.
    verify_after: Duration,
    /// Close masters unused for this long.
    idle: Duration,
}

impl<C: Connector> Pool<C> {
    pub fn new(conn: C, verify_after: Duration, idle: Duration) -> Self {
        Self {
            conn,
            slots: Mutex::new(HashMap::new()),
            settled: Condvar::new(),
            next_slot_id: AtomicU64::new(0),
            verify_after,
            idle,
        }
    }

    /// Ensure a live connection for `key`, reusing the existing master when verified recently.
    pub fn ensure(&self, key: &ConnKey) -> Result<(), Error> {
        self.ensure_cancelled(key, &Cancel::default())
    }

    /// Like [`Self::ensure`], but a cancelled token stops the next phase instead of handing off to
    /// a dead share: queued jobs exit before connecting, and a cancel raised mid-handshake fails
    /// with [`Error::Cancelled`] rather than timing out. One attempt only; no retries here.
    pub fn ensure_cancelled(&self, key: &ConnKey, cancel: &Cancel) -> Result<(), Error> {
        self.ensure_at_cancelled(key, cancel, Instant::now())
    }

    fn ensure_at_cancelled(
        &self,
        key: &ConnKey,
        cancel: &Cancel,
        now: Instant,
    ) -> Result<(), Error> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        self.evict_idle(now);
        // Pin the slot for the whole establish phase. Eviction skips busy slots, so no close can
        // start on a master this call is about to establish. A failed attempt releases the pin and
        // leaves no placeholder behind.
        let counted = self.pin(key);
        let result = self.refresh(key, cancel, now);
        self.release(key, counted, now);
        result
    }

    /// Reuses the master when it was verified recently; otherwise re-checks it or establishes it.
    /// Must run while the caller pins `key`.
    fn refresh(&self, key: &ConnKey, cancel: &Cancel, now: Instant) -> Result<(), Error> {
        let known = {
            let mut slots = self
                .slots
                .lock()
                .map_err(|_| Error::Io("pool poisoned".into()))?;
            match slots.get_mut(key) {
                Some(slot) => {
                    slot.used = now;
                    if let Some(verified) = slot.verified
                        && now.duration_since(verified) < self.verify_after
                    {
                        return Ok(());
                    }
                    slot.verified.is_some()
                }
                None => false,
            }
        };
        if known
            && !cancel.is_cancelled()
            && self.conn.is_alive_cancelled(key, cancel)
            && !cancel.is_cancelled()
        {
            return self.touch(key, now);
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        // Establish outside the lock so other hosts are not blocked by a slow handshake.
        self.conn.establish_cancelled(key, cancel)?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        self.touch(key, now)
    }

    /// Records a successful check or establish for `key`, creating the slot if a drop removed it.
    fn touch(&self, key: &ConnKey, now: Instant) -> Result<(), Error> {
        let slots = self
            .slots
            .lock()
            .map_err(|_| Error::Io("pool poisoned".into()))?;
        let mut slots = self.wait_settled(slots, key);
        // Hot path: the slot exists, so update it in place and never clone the key strings.
        if let Some(slot) = slots.get_mut(key) {
            slot.used = now;
            slot.verified = Some(now);
            return Ok(());
        }
        let id = self.next_slot_id.fetch_add(1, Ordering::Relaxed);
        slots.insert(
            key.clone(),
            Slot {
                verified: Some(now),
                used: now,
                busy: 0,
                id,
                closing: false,
            },
        );
        Ok(())
    }

    /// Marks the slot for `key` busy until the returned guard drops. Call right after
    /// [`Self::ensure_cancelled`], before the transfer starts. With no slot yet, a placeholder is
    /// created so the lease always counts; it is unverified, so the next `ensure` still establishes.
    pub fn hold(&self, key: &ConnKey) -> Lease<'_, C> {
        let counted = self.pin(key);
        Lease {
            pool: self,
            key: key.clone(),
            counted,
        }
    }

    /// Forget a connection after a transport failure so the next `ensure` re-establishes it.
    pub fn drop_key(&self, key: &ConnKey) {
        {
            let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            let mut slots = self.wait_settled(slots, key);
            self.mark_closing(&mut slots, key);
        }
        self.conn.close(key);
        self.finish_close(key);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.lock().map_or(0, |s| s.len())
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Marks `key` busy and returns the id of the slot it counted against. Waits out a close of
    /// `key` that is already running, and creates an unverified placeholder when no slot exists.
    fn pin(&self, key: &ConnKey) -> u64 {
        let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let mut slots = self.wait_settled(slots, key);
        if let Some(slot) = slots.get_mut(key) {
            slot.busy += 1;
            slot.id
        } else {
            let id = self.next_slot_id.fetch_add(1, Ordering::Relaxed);
            slots.insert(
                key.clone(),
                Slot {
                    verified: None,
                    used: Instant::now(),
                    busy: 1,
                    id,
                    closing: false,
                },
            );
            id
        }
    }

    /// Ends one pin or lease on the slot `counted`. A stale id (the slot was dropped and re-created
    /// since) changes nothing. An unverified placeholder that nothing holds any more is removed.
    fn release(&self, key: &ConnKey, counted: u64, used: Instant) {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(slot) = slots.get_mut(key) else {
            return;
        };
        if slot.id != counted {
            return;
        }
        slot.busy = slot.busy.saturating_sub(1);
        slot.used = used;
        if slot.busy == 0 && slot.verified.is_none() && !slot.closing {
            slots.remove(key);
        }
    }

    /// Drops idle slots and closes their masters. Each victim is marked `closing` under the lock,
    /// then closed with the lock released, so other hosts keep moving while `ssh -O exit` runs.
    /// A concurrent `ensure` for a victim waits for its close instead of establishing a master
    /// that this close would kill.
    fn evict_idle(&self, now: Instant) {
        let victims: Vec<ConnKey> = {
            let Ok(mut slots) = self.slots.lock() else {
                return;
            };
            slots
                .iter_mut()
                .filter_map(|(key, slot)| {
                    if slot.busy == 0 && !slot.closing && now.duration_since(slot.used) > self.idle
                    {
                        slot.closing = true;
                        Some(key.clone())
                    } else {
                        None
                    }
                })
                .collect()
        };
        for key in &victims {
            self.conn.close(key);
            self.finish_close(key);
        }
    }

    /// Blocks while `key` has a close in progress. Every path that attaches to a key goes through
    /// here, so no caller can see or extend a master that is being torn down.
    fn wait_settled<'a>(
        &self,
        mut slots: MutexGuard<'a, Slots>,
        key: &ConnKey,
    ) -> MutexGuard<'a, Slots> {
        while slots.get(key).is_some_and(|slot| slot.closing) {
            slots = self
                .settled
                .wait(slots)
                .unwrap_or_else(PoisonError::into_inner);
        }
        slots
    }

    /// Marks the slot for `key` as closing. With no slot, inserts a closing placeholder, so a
    /// close of a master that is not tracked still blocks concurrent establishes.
    fn mark_closing(&self, slots: &mut Slots, key: &ConnKey) {
        if let Some(slot) = slots.get_mut(key) {
            slot.closing = true;
        } else {
            let id = self.next_slot_id.fetch_add(1, Ordering::Relaxed);
            slots.insert(
                key.clone(),
                Slot {
                    verified: None,
                    used: Instant::now(),
                    busy: 0,
                    id,
                    closing: true,
                },
            );
        }
    }

    /// Removes the closing slot for `key` once its master is gone, and wakes the callers waiting.
    fn finish_close(&self, key: &ConnKey) {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if slots.get(key).is_some_and(|slot| slot.closing) {
            slots.remove(key);
        }
        drop(slots);
        self.settled.notify_all();
    }
}

impl<C: Connector> Drop for Lease<'_, C> {
    fn drop(&mut self) {
        self.pool.release(&self.key, self.counted, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Fake {
        establishes: AtomicUsize,
        alive: AtomicUsize,
        closes: AtomicUsize,
        fail_next: std::sync::atomic::AtomicBool,
        /// Pool that `close` probes: whether its slots lock was held when the close ran.
        probe: std::sync::OnceLock<std::sync::Weak<Pool<std::sync::Arc<Fake>>>>,
        close_saw_lock_held: std::sync::atomic::AtomicBool,
        /// Set while a close of host "a" runs; `establish` for "a" records whether it overlapped one.
        closing_now: std::sync::atomic::AtomicBool,
        establish_during_close: std::sync::atomic::AtomicBool,
        /// When set, a close of host "a" waits on this barrier twice: once to announce it is
        /// inside the close, and once to be released.
        gate: std::sync::OnceLock<std::sync::Arc<std::sync::Barrier>>,
    }

    impl Connector for std::sync::Arc<Fake> {
        fn establish(&self, key: &ConnKey) -> Result<(), Error> {
            if key.host == "a" && self.closing_now.load(Ordering::SeqCst) {
                self.establish_during_close.store(true, Ordering::SeqCst);
            }
            self.establishes.fetch_add(1, Ordering::SeqCst);
            if self.fail_next.swap(false, Ordering::SeqCst) {
                return Err(Error::ConnectionLost("refused".into()));
            }
            Ok(())
        }
        fn is_alive(&self, _: &ConnKey) -> bool {
            self.alive.fetch_add(1, Ordering::SeqCst);
            true
        }
        fn close(&self, key: &ConnKey) {
            self.closes.fetch_add(1, Ordering::SeqCst);
            if key.host == "a" {
                self.closing_now.store(true, Ordering::SeqCst);
            }
            if let Some(pool) = self.probe.get().and_then(std::sync::Weak::upgrade) {
                let held = pool.slots.try_lock().is_err();
                self.close_saw_lock_held.store(held, Ordering::SeqCst);
            }
            if key.host == "a"
                && let Some(gate) = self.gate.get()
            {
                gate.wait();
                gate.wait();
            }
            self.closing_now.store(false, Ordering::SeqCst);
        }
    }

    fn key(h: &str) -> ConnKey {
        ConnKey {
            user: None,
            host: h.into(),
            port: 22,
        }
    }

    #[test]
    fn reuses_connection_within_verify_window() {
        let fake = std::sync::Arc::new(Fake::default());
        let pool = Pool::new(
            fake.clone(),
            Duration::from_secs(30),
            Duration::from_secs(300),
        );
        for _ in 0..10 {
            pool.ensure(&key("a")).unwrap();
        }
        assert_eq!(fake.establishes.load(Ordering::SeqCst), 1);
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn rechecks_after_verify_window_without_reconnecting_when_alive() {
        let fake = std::sync::Arc::new(Fake::default());
        let pool = Pool::new(
            fake.clone(),
            Duration::from_secs(30),
            Duration::from_secs(300),
        );
        let t0 = Instant::now();
        let cancel = Cancel::default();
        pool.ensure_at_cancelled(&key("a"), &cancel, t0).unwrap();
        pool.ensure_at_cancelled(&key("a"), &cancel, t0 + Duration::from_secs(31))
            .unwrap();
        assert_eq!(fake.alive.load(Ordering::SeqCst), 1);
        assert_eq!(fake.establishes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn drop_forces_reestablish_and_failures_propagate() {
        let fake = std::sync::Arc::new(Fake::default());
        let pool = Pool::new(
            fake.clone(),
            Duration::from_secs(30),
            Duration::from_secs(300),
        );
        pool.ensure(&key("a")).unwrap();
        pool.drop_key(&key("a"));
        assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
        fake.fail_next.store(true, Ordering::SeqCst);
        assert!(matches!(
            pool.ensure(&key("a")),
            Err(Error::ConnectionLost(_))
        ));
        assert_eq!(pool.len(), 0);
        pool.ensure(&key("a")).unwrap();
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn idle_masters_are_evicted_and_closed() {
        let fake = std::sync::Arc::new(Fake::default());
        let pool = Pool::new(
            fake.clone(),
            Duration::from_secs(30),
            Duration::from_secs(300),
        );
        let t0 = Instant::now();
        let cancel = Cancel::default();
        pool.ensure_at_cancelled(&key("a"), &cancel, t0).unwrap();
        pool.ensure_at_cancelled(&key("b"), &cancel, t0 + Duration::from_secs(200))
            .unwrap();
        pool.ensure_at_cancelled(&key("c"), &cancel, t0 + Duration::from_secs(400))
            .unwrap();
        assert_eq!(
            fake.closes.load(Ordering::SeqCst),
            1,
            "only 'a' is idle >300s"
        );
        assert_eq!(pool.len(), 2);
    }

    #[test]
    fn busy_master_survives_idle_eviction_until_released() {
        let fake = std::sync::Arc::new(Fake::default());
        let pool = Pool::new(
            fake.clone(),
            Duration::from_secs(30),
            Duration::from_secs(300),
        );
        let t0 = Instant::now();
        let cancel = Cancel::default();
        pool.ensure_at_cancelled(&key("a"), &cancel, t0).unwrap();
        let lease = pool.hold(&key("a"));
        // 'a' is idle by the clock after 400 s, but a transfer is still streaming over it.
        pool.ensure_at_cancelled(&key("b"), &cancel, t0 + Duration::from_secs(400))
            .unwrap();
        assert_eq!(
            fake.closes.load(Ordering::SeqCst),
            0,
            "busy 'a' must not close"
        );
        assert_eq!(pool.len(), 2);
        drop(lease);
        // Released: the idle clock restarts at the release, so 'a' is evicted on the next sweep.
        pool.ensure_at_cancelled(
            &key("c"),
            &cancel,
            Instant::now() + Duration::from_secs(400),
        )
        .unwrap();
        assert_eq!(fake.closes.load(Ordering::SeqCst), 1, "'a' idle again");
        assert_eq!(pool.len(), 2, "'b' and 'c' remain");
    }

    #[test]
    fn stale_lease_does_not_release_a_reestablished_master() {
        let fake = std::sync::Arc::new(Fake::default());
        let pool = Pool::new(
            fake.clone(),
            Duration::from_secs(30),
            Duration::from_secs(300),
        );
        let t0 = Instant::now();
        let cancel = Cancel::default();
        pool.ensure_at_cancelled(&key("a"), &cancel, t0).unwrap();
        let old = pool.hold(&key("a"));
        // A transport failure drops 'a'; the next request re-establishes it and streams over it.
        pool.drop_key(&key("a"));
        pool.ensure_at_cancelled(&key("a"), &cancel, t0).unwrap();
        let current = pool.hold(&key("a"));
        drop(old);
        pool.ensure_at_cancelled(&key("b"), &cancel, t0 + Duration::from_secs(400))
            .unwrap();
        assert_eq!(
            fake.closes.load(Ordering::SeqCst),
            1,
            "only drop_key closed; the re-established 'a' is still busy"
        );
        drop(current);
    }

    #[test]
    fn idle_master_is_closed_outside_the_slots_lock() {
        let fake = std::sync::Arc::new(Fake::default());
        let pool = std::sync::Arc::new(Pool::new(
            fake.clone(),
            Duration::from_secs(30),
            Duration::from_secs(300),
        ));
        fake.probe.set(std::sync::Arc::downgrade(&pool)).unwrap();
        let t0 = Instant::now();
        let cancel = Cancel::default();
        pool.ensure_at_cancelled(&key("a"), &cancel, t0).unwrap();
        pool.ensure_at_cancelled(&key("b"), &cancel, t0 + Duration::from_secs(400))
            .unwrap();
        assert_eq!(fake.closes.load(Ordering::SeqCst), 1, "'a' is idle >300s");
        assert!(
            !fake.close_saw_lock_held.load(Ordering::SeqCst),
            "eviction must not hold the slots lock while ssh -O exit runs, or one hung close stalls every host"
        );
    }

    #[test]
    fn evicted_key_waits_for_its_close_while_other_hosts_keep_moving() {
        let fake = std::sync::Arc::new(Fake::default());
        let pool = std::sync::Arc::new(Pool::new(
            fake.clone(),
            Duration::from_secs(30),
            Duration::from_secs(300),
        ));
        let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
        fake.gate.set(gate.clone()).unwrap();
        let t0 = Instant::now();
        let later = t0 + Duration::from_secs(400);
        pool.ensure_at_cancelled(&key("a"), &Cancel::default(), t0)
            .unwrap();
        // Evicting 'a' starts its close, which parks on the gate.
        let evictor = {
            let pool = pool.clone();
            std::thread::spawn(move || {
                pool.ensure_at_cancelled(&key("b"), &Cancel::default(), later)
            })
        };
        gate.wait(); // the close of 'a' is running now
        // Another host is served while 'a' is still closing: the close holds no pool lock.
        pool.ensure_at_cancelled(&key("c"), &Cancel::default(), later)
            .unwrap();
        // A request for 'a' itself waits for that close, then establishes a fresh master.
        let racer = {
            let pool = pool.clone();
            std::thread::spawn(move || pool.ensure_at_cancelled(&key("a"), &Cancel::default(), t0))
        };
        gate.wait(); // release the close
        evictor.join().unwrap().unwrap();
        racer.join().unwrap().unwrap();
        assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
        assert!(
            !fake.establish_during_close.load(Ordering::SeqCst),
            "a master for 'a' must not be established while its close is still running"
        );
        assert_eq!(
            fake.establishes.load(Ordering::SeqCst),
            4,
            "'a', 'c', 'b', then 'a' again"
        );
        assert_eq!(pool.len(), 3, "'a' re-established, 'b' and 'c' live");
    }

    #[test]
    fn hold_on_missing_slot_counts_and_stays_unverified() {
        let fake = std::sync::Arc::new(Fake::default());
        let pool = Pool::new(
            fake.clone(),
            Duration::from_secs(30),
            Duration::from_secs(300),
        );
        let t0 = Instant::now();
        let cancel = Cancel::default();
        let lease = pool.hold(&key("a"));
        assert_eq!(pool.len(), 1, "the lease creates a counted placeholder");
        // The placeholder has no verified master, so the next ensure establishes instead of reusing.
        pool.ensure_at_cancelled(&key("a"), &cancel, t0).unwrap();
        assert_eq!(fake.establishes.load(Ordering::SeqCst), 1);
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
        pool.ensure_at_cancelled(&key("b"), &cancel, t0 + Duration::from_secs(400))
            .unwrap();
        assert_eq!(
            fake.closes.load(Ordering::SeqCst),
            0,
            "busy 'a' must not close"
        );
        assert_eq!(pool.len(), 2);
        drop(lease);
        pool.ensure_at_cancelled(
            &key("c"),
            &cancel,
            Instant::now() + Duration::from_secs(400),
        )
        .unwrap();
        assert_eq!(fake.closes.load(Ordering::SeqCst), 1, "'a' idle again");
        assert_eq!(pool.len(), 2, "'b' and 'c' remain");
    }
}
