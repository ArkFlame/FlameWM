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
            width: width as i32,
            height: height as i32,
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
}

#[derive(Debug, Default)]
struct Slot {
    leases: u32,
}

/// The export ring of one output: which slot holds the current frame, which slots are leased,
/// the damage of the current frame and a publish sequence number.
#[derive(Debug)]
pub struct SlotBook {
    slots: Vec<Slot>,
    current: Option<usize>,
    damage: Vec<DamageRect>,
    seq: u64,
}

impl SlotBook {
    #[must_use]
    pub fn new(slot_count: usize) -> Self {
        Self {
            slots: (0..slot_count).map(|_| Slot::default()).collect(),
            current: None,
            damage: Vec::new(),
            seq: 0,
        }
    }

    /// The slot the producer may render the next frame into: not the current frame and not
    /// leased. `None` when every slot is busy, in which case the producer skips the export.
    #[must_use]
    pub fn render_target(&self) -> Option<usize> {
        (0..self.slots.len())
            .find(|&index| Some(index) != self.current && self.slots[index].leases == 0)
    }

    /// Makes `slot` the current frame with `damage`. While `locked` the frame is refused and the
    /// previous current frame is dropped as well. Returns the new publish sequence number.
    pub fn publish(
        &mut self,
        slot: usize,
        damage: Vec<DamageRect>,
        locked: bool,
    ) -> Result<u64, PublishError> {
        if locked {
            self.invalidate();
            return Err(PublishError::Locked);
        }
        let entry = self.slots.get(slot).ok_or(PublishError::UnknownSlot)?;
        if entry.leases > 0 {
            return Err(PublishError::Busy);
        }
        self.current = Some(slot);
        self.damage = damage;
        self.seq += 1;
        Ok(self.seq)
    }

    /// Takes a lease on the current frame's slot and returns it.
    pub fn lease(&mut self, locked: bool) -> Result<usize, LeaseError> {
        if locked {
            self.invalidate();
            return Err(LeaseError::Locked);
        }
        let slot = self.current.ok_or(LeaseError::NoFrame)?;
        self.slots[slot].leases += 1;
        Ok(slot)
    }

    /// Ends one lease on `slot`. Extra releases are ignored.
    pub fn release(&mut self, slot: usize) {
        if let Some(entry) = self.slots.get_mut(slot) {
            entry.leases = entry.leases.saturating_sub(1);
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

    #[must_use]
    pub fn leases(&self, slot: usize) -> u32 {
        self.slots.get(slot).map_or(0, |entry| entry.leases)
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
        book.publish(0, vec![DamageRect::full(4, 4)], false)
            .unwrap();
        assert_eq!(book.render_target(), Some(1));
        assert_eq!(book.lease(false), Ok(0));
        book.publish(1, Vec::new(), false).unwrap();
        // Slot 0 is leased, slot 1 is current, so only slot 2 is free.
        assert_eq!(book.render_target(), Some(2));
    }

    #[test]
    fn a_leased_slot_cannot_be_overwritten() {
        let mut book = SlotBook::new(2);
        book.publish(0, Vec::new(), false).unwrap();
        book.lease(false).unwrap();
        book.publish(1, Vec::new(), false).unwrap();
        assert_eq!(book.publish(0, Vec::new(), false), Err(PublishError::Busy));
        book.release(0);
        assert!(book.publish(0, Vec::new(), false).is_ok());
    }

    #[test]
    fn every_slot_busy_means_no_render_target() {
        let mut book = SlotBook::new(2);
        book.publish(0, Vec::new(), false).unwrap();
        book.lease(false).unwrap();
        book.publish(1, Vec::new(), false).unwrap();
        // Slot 0 is leased and slot 1 is current: no slot is free.
        assert_eq!(book.render_target(), None);
    }

    #[test]
    fn locked_publish_is_refused_and_drops_the_current_frame() {
        let mut book = SlotBook::new(2);
        book.publish(0, vec![DamageRect::full(8, 8)], false)
            .unwrap();
        assert_eq!(book.publish(1, Vec::new(), true), Err(PublishError::Locked));
        assert_eq!(book.current(), None);
        assert!(book.damage().is_empty());
        // After unlock the pre-lock frame is not served again.
        assert_eq!(book.lease(false), Err(LeaseError::NoFrame));
    }

    #[test]
    fn locked_lease_is_refused_and_drops_the_current_frame() {
        let mut book = SlotBook::new(2);
        book.publish(0, Vec::new(), false).unwrap();
        assert_eq!(book.lease(true), Err(LeaseError::Locked));
        assert_eq!(book.current(), None);
        assert_eq!(book.leases(0), 0);
    }

    #[test]
    fn leases_are_counted_and_release_saturates() {
        let mut book = SlotBook::new(2);
        book.publish(0, Vec::new(), false).unwrap();
        book.lease(false).unwrap();
        book.lease(false).unwrap();
        assert_eq!(book.leases(0), 2);
        book.release(0);
        book.release(0);
        book.release(0);
        assert_eq!(book.leases(0), 0);
        assert_eq!(book.render_target(), Some(1));
    }

    #[test]
    fn publish_replaces_damage_and_advances_the_sequence() {
        let mut book = SlotBook::new(2);
        assert_eq!(book.publish(0, vec![DamageRect::full(2, 2)], false), Ok(1));
        assert_eq!(book.publish(1, Vec::new(), false), Ok(2));
        assert_eq!(book.seq(), 2);
        assert!(book.damage().is_empty());
    }

    #[test]
    fn unknown_slot_is_refused() {
        let mut book = SlotBook::new(1);
        assert_eq!(
            book.publish(5, Vec::new(), false),
            Err(PublishError::UnknownSlot)
        );
        assert_eq!(book.render_target(), Some(0));
    }
}
