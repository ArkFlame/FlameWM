//! Connection pool. ssh's `ControlMaster` holds the real socket; the pool decides when a
//! connection must be (re)established or re-verified, and evicts idle masters.

use crate::Error;
use crate::cancel::Cancel;
use crate::transport::ConnKey;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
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

#[derive(Clone, Copy, Debug)]
struct Slot {
    verified: Instant,
    used: Instant,
    /// Transfers streaming over this master. A busy slot is never evicted for idleness.
    busy: usize,
    /// Identity of this master. A lease releases only the slot it counted against, so a stale lease
    /// cannot release a newer master that was re-established under the same key.
    id: u64,
}

/// Keeps a slot busy while a transfer streams over its master. Dropping it releases the slot and
/// restarts the idle clock from the release, so a long transfer is never cut by idle eviction.
#[must_use]
pub struct Lease<'a, C: Connector> {
    pool: &'a Pool<C>,
    key: ConnKey,
    /// Id of the slot this lease counted against; `None` when no slot existed, so the drop leaves
    /// the slots alone.
    counted: Option<u64>,
}

pub struct Pool<C: Connector> {
    conn: C,
    slots: Mutex<HashMap<ConnKey, Slot>>,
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
        for stale in self.take_idle(now) {
            self.conn.close(&stale);
        }
        let known = {
            let mut slots = self
                .slots
                .lock()
                .map_err(|_| Error::Io("pool poisoned".into()))?;
            match slots.get_mut(key) {
                Some(slot) => {
                    slot.used = now;
                    if now.duration_since(slot.verified) < self.verify_after {
                        return Ok(());
                    }
                    true
                }
                None => false,
            }
        };
        if known
            && !cancel.is_cancelled()
            && self.conn.is_alive_cancelled(key, cancel)
            && !cancel.is_cancelled()
        {
            self.touch(key, now, true)?;
            return Ok(());
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        // Establish outside the lock so other hosts are not blocked by a slow handshake.
        self.conn.establish_cancelled(key, cancel)?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        self.touch(key, now, true)
    }

    fn touch(&self, key: &ConnKey, now: Instant, verified: bool) -> Result<(), Error> {
        let mut slots = self
            .slots
            .lock()
            .map_err(|_| Error::Io("pool poisoned".into()))?;
        // Hot path: the slot exists, so update it in place and never clone the key strings.
        if let Some(slot) = slots.get_mut(key) {
            slot.used = now;
            if verified {
                slot.verified = now;
            }
            return Ok(());
        }
        let id = self.next_slot_id.fetch_add(1, Ordering::Relaxed);
        slots.insert(
            key.clone(),
            Slot {
                verified: now,
                used: now,
                busy: 0,
                id,
            },
        );
        Ok(())
    }

    /// Marks the slot for `key` busy until the returned guard drops. Call right after
    /// [`Self::ensure_cancelled`], before the transfer starts.
    pub fn hold(&self, key: &ConnKey) -> Lease<'_, C> {
        // A poisoned lock still gets its counter touched, so the slot is never left busy forever.
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let counted = slots.get_mut(key).map(|slot| {
            slot.busy += 1;
            slot.id
        });
        drop(slots);
        Lease {
            pool: self,
            key: key.clone(),
            counted,
        }
    }

    /// Forget a connection after a transport failure so the next `ensure` re-establishes it.
    pub fn drop_key(&self, key: &ConnKey) {
        if let Ok(mut slots) = self.slots.lock() {
            slots.remove(key);
        }
        self.conn.close(key);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.lock().map_or(0, |s| s.len())
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn take_idle(&self, now: Instant) -> Vec<ConnKey> {
        let Ok(mut slots) = self.slots.lock() else {
            return Vec::new();
        };
        if slots.is_empty() {
            return Vec::new();
        }
        let mut stale: Vec<ConnKey> = Vec::new();
        slots.retain(|key, slot| {
            if slot.busy == 0 && now.duration_since(slot.used) > self.idle {
                stale.push(key.clone());
                false
            } else {
                true
            }
        });
        stale
    }
}

impl<C: Connector> Drop for Lease<'_, C> {
    fn drop(&mut self) {
        let Some(id) = self.counted else {
            return;
        };
        let mut slots = self
            .pool
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = slots.get_mut(&self.key)
            && slot.id == id
        {
            slot.busy = slot.busy.saturating_sub(1);
            slot.used = Instant::now();
        }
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
    }

    impl Connector for std::sync::Arc<Fake> {
        fn establish(&self, _: &ConnKey) -> Result<(), Error> {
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
        fn close(&self, _: &ConnKey) {
            self.closes.fetch_add(1, Ordering::SeqCst);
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
}
