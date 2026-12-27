//! Scrollback memory shared by every live screen. Each screen may retain an equal share of one total, so a heavy tab
//! cannot starve the others and the sum stays bounded however many tabs and panes are open. A screen joins when it is
//! created and leaves when it drops, so every share follows the live screen count.
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Most scrollback one screen retains, however few screens are open. A lone screen is capped at this, as it always was.
pub const SCREEN_BYTE_BUDGET: usize = 64 * 1024 * 1024;

/// Scrollback all live screens retain together. Eight screens each keep the full per-screen budget, so normal use with
/// a few tabs and panes is unchanged; beyond that each share shrinks to hold the total at this figure.
pub const TOTAL_BYTE_BUDGET: usize = 8 * SCREEN_BYTE_BUDGET;

/// Smallest share a screen is trimmed to. Past `TOTAL_BYTE_BUDGET / SCREEN_BYTE_FLOOR` (128) screens the floors add up
/// to more than the total: the price of never trimming a screen below this.
pub const SCREEN_BYTE_FLOOR: usize = 4 * 1024 * 1024;

/// Byte cap of each of `screens` live screens: an equal share of `total`, kept between the floor and the per-screen
/// maximum. Zero screens count as one.
#[must_use]
pub fn screen_cap(total: usize, screens: usize) -> usize {
    (total / screens.max(1)).clamp(SCREEN_BYTE_FLOOR, SCREEN_BYTE_BUDGET)
}

/// The budget itself. Create one per application with `new`; each screen takes a `ScrollbackShare` from it.
#[derive(Debug)]
pub struct ScrollbackBudget {
    total: usize,
    screens: AtomicUsize,
}

impl ScrollbackBudget {
    #[must_use]
    pub fn new(total: usize) -> Arc<Self> {
        Arc::new(Self {
            total,
            screens: AtomicUsize::new(0),
        })
    }

    /// Joins the budget as one live screen. The share is given back when the returned guard drops.
    #[must_use]
    pub fn join(self: &Arc<Self>) -> ScrollbackShare {
        self.screens.fetch_add(1, Ordering::Relaxed);
        ScrollbackShare {
            budget: Arc::clone(self),
        }
    }

    /// Live screens currently sharing the budget.
    #[must_use]
    pub fn screens(&self) -> usize {
        self.screens.load(Ordering::Relaxed)
    }

    /// Byte cap each live screen may retain right now.
    #[must_use]
    pub fn screen_cap(&self) -> usize {
        screen_cap(self.total, self.screens())
    }
}

/// One screen's place in a `ScrollbackBudget`. Dropping it returns the screen's share to the others.
#[derive(Debug)]
pub struct ScrollbackShare {
    budget: Arc<ScrollbackBudget>,
}

impl ScrollbackShare {
    /// Byte cap for this screen right now.
    #[must_use]
    pub fn screen_cap(&self) -> usize {
        self.budget.screen_cap()
    }

    /// The budget this share belongs to, so a screen rebuilt in place (RIS) can join the same one.
    #[must_use]
    pub fn budget(&self) -> Arc<ScrollbackBudget> {
        Arc::clone(&self.budget)
    }
}

impl Drop for ScrollbackShare {
    fn drop(&mut self) {
        self.budget.screens.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1024 * 1024;

    #[test]
    fn a_lone_screen_keeps_the_full_per_screen_budget() {
        assert_eq!(screen_cap(TOTAL_BYTE_BUDGET, 1), SCREEN_BYTE_BUDGET);
        assert_eq!(screen_cap(TOTAL_BYTE_BUDGET, 0), SCREEN_BYTE_BUDGET);
    }

    #[test]
    fn up_to_eight_screens_keep_the_full_budget() {
        for screens in 1..=8 {
            assert_eq!(screen_cap(TOTAL_BYTE_BUDGET, screens), SCREEN_BYTE_BUDGET);
        }
    }

    #[test]
    fn beyond_eight_screens_the_total_is_split_equally() {
        assert_eq!(screen_cap(TOTAL_BYTE_BUDGET, 9), TOTAL_BYTE_BUDGET / 9);
        assert_eq!(screen_cap(TOTAL_BYTE_BUDGET, 16), 32 * MIB);
        assert_eq!(screen_cap(TOTAL_BYTE_BUDGET, 32), 16 * MIB);
    }

    #[test]
    fn no_screen_falls_below_the_floor() {
        assert_eq!(screen_cap(TOTAL_BYTE_BUDGET, 1000), SCREEN_BYTE_FLOOR);
        assert_eq!(screen_cap(0, 4), SCREEN_BYTE_FLOOR);
    }

    #[test]
    fn joining_and_leaving_moves_every_share() {
        let budget = ScrollbackBudget::new(TOTAL_BYTE_BUDGET);
        assert_eq!(budget.screen_cap(), SCREEN_BYTE_BUDGET);
        let mut shares: Vec<ScrollbackShare> = (0..16).map(|_| budget.join()).collect();
        assert_eq!(budget.screens(), 16);
        assert_eq!(budget.screen_cap(), 32 * MIB);
        assert_eq!(shares[0].screen_cap(), 32 * MIB);
        shares.truncate(8);
        assert_eq!(budget.screens(), 8);
        assert_eq!(budget.screen_cap(), SCREEN_BYTE_BUDGET);
        drop(shares);
        assert_eq!(budget.screens(), 0);
    }
}
