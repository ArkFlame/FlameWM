//! Slot bookkeeping for one output's dmabuf export ring.
//!
//! The producer owns a small ring of buffers per output. Exactly one slot is the *current* frame
//! (the last published one). A consumer that receives a frame takes a *lease* on that slot; a
//! leased slot is never rendered into or re-published, so a consumer reading the dmabuf never sees
//! the producer overwrite it. Leases end when the consumer hands the frame back.
//!
//! A locked session withholds every frame: `publish` and `lease` refuse while locked, and entering
//! the lock drops the current frame so a pre-lock frame cannot be served after unlock.
//!
//! This module is pure bookkeeping (no fds, no GPU) so its rules are tested on the host.
//!
//! Every lease is identified by an opaque [`LeaseToken`] minted by [`SlotBook::lease`]. A release
//! names the token, never the slot, so a double release or a stale token (one whose slot was
//! re-leased since) cannot end someone else's lease.

use std::sync::atomic::{AtomicU64, Ordering};

/// Damage rectangle in output pixels, `(x, y)` top-left, `width` by `height`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl DamageRect {
    /// The whole frame, used when the producer cannot say what changed.
    #[must_use]
    pub const fn full(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            // Saturates instead of wrapping: a size past i32::MAX must not describe a negative rect.
            // `try_from` is not const, so the clamp is written out.
            width: if width > i32::MAX as u32 {
                i32::MAX
            } else {
                width as i32
            },
            height: if height > i32::MAX as u32 {
                i32::MAX
            } else {
                height as i32
            },
        }
    }
}

/// Why a frame could not be published into a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishError {
    /// The session is locked; nothing may be exported.
    Locked,
    /// The slot index is outside the ring.
    UnknownSlot,
    /// A consumer still leases this slot, so the producer must not overwrite it.
    Busy,
}

/// Why no frame could be leased.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseError {
    /// The session is locked; nothing may be exported.
    Locked,
    /// Nothing has been published since the last invalidation.
    NoFrame,
    /// The book already holds [`MAX_LIVE_LEASES`] live leases: a consumer is not releasing, and
    /// the ring must not grow without bound.
    NoSlot,
}

/// Upper bound on live leases per book. A healthy consumer holds a handful; past this the
/// producer is told there is no slot instead of the live list growing forever.
pub const MAX_LIVE_LEASES: usize = 64;

/// Proof of one live lease on a slot. Opaque: the fields are private, so only [`SlotBook::lease`]
/// mints one. Ids come from a process-wide counter and are never reused, so a token matches at
/// most one lease in at most one book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseToken {
    slot: usize,
    id: u64,
}

impl LeaseToken {
    /// The slot this lease holds.
    #[must_use]
    pub const fn slot(self) -> usize {
        self.slot
    }
}

static NEXT_LEASE_ID: AtomicU64 = AtomicU64::new(1);

/// The export ring of one output: which slot holds the current frame, which leases are live,
/// the damage of the current frame and a publish sequence number.
#[derive(Debug)]
pub struct SlotBook {
    slot_count: usize,
    live: Vec<LeaseToken>,
    current: Option<usize>,
    damage: Vec<DamageRect>,
    seq: u64,
}

impl SlotBook {
    #[must_use]
    pub fn new(slot_count: usize) -> Self {
        Self {
            slot_count,
            live: Vec::new(),
            current: None,
            damage: Vec::new(),
            seq: 0,
        }
    }

    /// The slot the producer may render the next frame into: not the current frame and not
    /// leased. `None` when every slot is busy, in which case the producer skips the export.
    #[must_use]
    pub fn render_target(&self) -> Option<usize> {
        (0..self.slot_count).find(|&index| Some(index) != self.current && self.leases(index) == 0)
    }

    /// Makes `slot` the current frame with `damage`. While `locked` the frame is refused and the
    /// previous current frame is dropped as well. Returns the new publish sequence number.
    ///
    /// The damage is copied into the book's own buffer, which keeps its capacity across frames, so
    /// a steady publish cadence allocates nothing.
    pub fn publish(
        &mut self,
        slot: usize,
        damage: &[DamageRect],
        locked: bool,
    ) -> Result<u64, PublishError> {
        if locked {
            self.invalidate();
            return Err(PublishError::Locked);
        }
        if slot >= self.slot_count {
            return Err(PublishError::UnknownSlot);
        }
        if self.leases(slot) > 0 {
            return Err(PublishError::Busy);
        }
        self.current = Some(slot);
        self.damage.clear();
        self.damage.extend_from_slice(damage);
        self.seq += 1;
        Ok(self.seq)
    }

    /// Takes a lease on the current frame's slot and returns its token.
    pub fn lease(&mut self, locked: bool) -> Result<LeaseToken, LeaseError> {
        if locked {
            self.invalidate();
            return Err(LeaseError::Locked);
        }
        let slot = self.current.ok_or(LeaseError::NoFrame)?;
        if self.live.len() >= MAX_LIVE_LEASES {
            return Err(LeaseError::NoSlot);
        }
        let token = LeaseToken {
            slot,
            id: NEXT_LEASE_ID.fetch_add(1, Ordering::Relaxed),
        };
        self.live.push(token);
        Ok(token)
    }

    /// Ends the lease `token` names. Returns `false` and changes nothing when that lease is not
    /// live: a double release, a stale token whose slot was re-leased since, or a token from
    /// another book.
    pub fn release(&mut self, token: LeaseToken) -> bool {
        match self.live.iter().position(|live| *live == token) {
            Some(index) => {
                self.live.swap_remove(index);
                true
            }
            None => false,
        }
    }

    /// Forgets the current frame, for example when the session locks. Leases stay valid until
    /// their consumers release them; the producer simply cannot re-publish those slots.
    pub fn invalidate(&mut self) {
        self.current = None;
        self.damage.clear();
    }

    #[must_use]
    pub fn current(&self) -> Option<usize> {
        self.current
    }

    /// Damage of the current frame, empty when there is none.
    #[must_use]
    pub fn damage(&self) -> &[DamageRect] {
        &self.damage
    }

    /// Number of live leases on `slot`.
    #[must_use]
    pub fn leases(&self, slot: usize) -> u32 {
        let count = self.live.iter().filter(|token| token.slot == slot).count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub fn seq(&self) -> u64 {
        self.seq
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_target_avoids_the_current_and_leased_slots() {
        let mut book = SlotBook::new(3);
        assert_eq!(book.render_target(), Some(0));
        book.publish(0, &[DamageRect::full(4, 4)], false).unwrap();
        assert_eq!(book.render_target(), Some(1));
        assert_eq!(book.lease(false).map(LeaseToken::slot), Ok(0));
        book.publish(1, &[], false).unwrap();
        // Slot 0 is leased, slot 1 is current, so only slot 2 is free.
        assert_eq!(book.render_target(), Some(2));
    }

    #[test]
    fn a_leased_slot_cannot_be_overwritten() {
        let mut book = SlotBook::new(2);
        book.publish(0, &[], false).unwrap();
        let token = book.lease(false).unwrap();
        book.publish(1, &[], false).unwrap();
        assert_eq!(book.publish(0, &[], false), Err(PublishError::Busy));
        assert!(book.release(token));
        assert!(book.publish(0, &[], false).is_ok());
    }

    #[test]
    fn lease_is_capped_when_consumers_never_release() {
        let mut book = SlotBook::new(2);
        book.publish(0, &[], false).unwrap();
        let mut tokens = Vec::new();
        for _ in 0..MAX_LIVE_LEASES {
            tokens.push(book.lease(false).unwrap());
        }
        assert_eq!(book.lease(false), Err(LeaseError::NoSlot));
        assert_eq!(book.leases(0), MAX_LIVE_LEASES as u32);
        assert!(book.release(tokens.pop().unwrap()));
        assert!(book.lease(false).is_ok());
    }

    #[test]
    fn every_slot_busy_means_no_render_target() {
        let mut book = SlotBook::new(2);
        book.publish(0, &[], false).unwrap();
        book.lease(false).unwrap();
        book.publish(1, &[], false).unwrap();
        // Slot 0 is leased and slot 1 is current: no slot is free.
        assert_eq!(book.render_target(), None);
    }

    #[test]
    fn locked_publish_is_refused_and_drops_the_current_frame() {
        let mut book = SlotBook::new(2);
        book.publish(0, &[DamageRect::full(8, 8)], false).unwrap();
        assert_eq!(book.publish(1, &[], true), Err(PublishError::Locked));
        assert_eq!(book.current(), None);
        assert_eq!(book.damage().len(), 0);
        // After unlock the pre-lock frame is not served again.
        assert_eq!(book.lease(false), Err(LeaseError::NoFrame));
    }

    #[test]
    fn locked_lease_is_refused_and_drops_the_current_frame() {
        let mut book = SlotBook::new(2);
        book.publish(0, &[], false).unwrap();
        assert_eq!(book.lease(true), Err(LeaseError::Locked));
        assert_eq!(book.current(), None);
        assert_eq!(book.leases(0), 0);
    }

    #[test]
    fn leases_are_counted_and_each_token_releases_once() {
        let mut book = SlotBook::new(2);
        book.publish(0, &[], false).unwrap();
        let first = book.lease(false).unwrap();
        let second = book.lease(false).unwrap();
        assert_ne!(first, second, "every lease gets its own token");
        assert_eq!(book.leases(0), 2);
        assert!(book.release(first));
        assert_eq!(book.leases(0), 1);
        assert!(book.release(second));
        assert_eq!(book.leases(0), 0);
        assert_eq!(book.render_target(), Some(1));
    }

    #[test]
    fn double_release_is_a_no_op() {
        let mut book = SlotBook::new(2);
        book.publish(0, &[], false).unwrap();
        let held = book.lease(false).unwrap();
        let other = book.lease(false).unwrap();
        assert!(book.release(held));
        // The second release of the same token must not end the other live lease.
        assert!(
            !book.release(held),
            "a double release reports nothing ended"
        );
        assert_eq!(book.leases(0), 1);
        assert!(book.release(other));
        assert_eq!(book.leases(0), 0);
        assert!(!book.release(other), "already fully released");
        assert_eq!(book.leases(0), 0);
    }

    #[test]
    fn stale_token_cannot_release_a_re_leased_slot() {
        let mut book = SlotBook::new(2);
        book.publish(0, &[], false).unwrap();
        let stale = book.lease(false).unwrap();
        assert!(book.release(stale));
        // Slot 0 is published again and leased by a new consumer.
        book.publish(0, &[], false).unwrap();
        let fresh = book.lease(false).unwrap();
        assert_eq!(stale.slot(), fresh.slot(), "same slot, different lease");
        assert!(
            !book.release(stale),
            "the stale token names a lease that ended"
        );
        assert_eq!(book.leases(0), 1, "the fresh lease is untouched");
        assert!(book.release(fresh));
    }

    #[test]
    fn token_from_another_book_is_refused() {
        let mut first = SlotBook::new(1);
        let mut second = SlotBook::new(1);
        first.publish(0, &[], false).unwrap();
        second.publish(0, &[], false).unwrap();
        let token = first.lease(false).unwrap();
        assert!(!second.release(token), "ids are unique across books");
        assert_eq!(first.leases(0), 1);
        assert!(first.release(token));
    }

    #[test]
    fn publish_replaces_damage_and_advances_the_sequence() {
        let mut book = SlotBook::new(2);
        assert_eq!(book.publish(0, &[DamageRect::full(2, 2)], false), Ok(1));
        assert_eq!(book.publish(1, &[], false), Ok(2));
        assert_eq!(book.seq(), 2);
        assert_eq!(book.damage().len(), 0);
    }

    #[test]
    fn unknown_slot_is_refused() {
        let mut book = SlotBook::new(1);
        assert_eq!(book.publish(5, &[], false), Err(PublishError::UnknownSlot));
        assert_eq!(book.render_target(), Some(0));
    }

    #[test]
    fn full_damage_never_goes_negative_for_huge_sizes() {
        let rect = DamageRect::full(u32::MAX, 16);
        assert_eq!((rect.width, rect.height), (i32::MAX, 16));
        assert_eq!(DamageRect::full(1920, 1080).width, 1920);
    }
}
