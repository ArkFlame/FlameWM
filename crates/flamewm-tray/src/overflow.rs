//! Overflow policy for the panel tray strip. Pure: decides how many items fit and whether the
//! chevron that opens the overflow list takes a slot.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverflowPlan {
    /// Items shown inline, taken from the front of the registry order.
    pub visible: usize,
    /// Items not shown inline; reachable through the overflow chevron when `chevron` is true.
    pub overflow: usize,
    /// True when the chevron occupies one of the `max_slots`. Never true when `max_slots == 0`,
    /// because a chevron cannot take a slot that does not exist.
    pub chevron: bool,
}

/// Fits `total` items into `max_slots` inline slots. When items do not fit and at least one slot
/// exists, one slot is reserved for the chevron; with no slots there is nowhere to put one. Either
/// way `visible + usize::from(chevron) <= max_slots` always holds.
#[must_use]
pub const fn plan_overflow(total: usize, max_slots: usize) -> OverflowPlan {
    if total <= max_slots {
        return OverflowPlan {
            visible: total,
            overflow: 0,
            chevron: false,
        };
    }
    let visible = max_slots.saturating_sub(1);
    // A chevron needs one of the slots to exist; with zero slots there is nowhere to put it, so
    // the plan must not claim one and violate `visible + usize::from(chevron) <= max_slots`.
    let chevron = max_slots > 0;
    OverflowPlan {
        visible,
        overflow: total - visible,
        chevron,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_fits_without_chevron() {
        assert_eq!(
            plan_overflow(3, 4),
            OverflowPlan {
                visible: 3,
                overflow: 0,
                chevron: false
            }
        );
        assert_eq!(
            plan_overflow(4, 4),
            OverflowPlan {
                visible: 4,
                overflow: 0,
                chevron: false
            }
        );
        assert_eq!(
            plan_overflow(0, 4),
            OverflowPlan {
                visible: 0,
                overflow: 0,
                chevron: false
            }
        );
    }

    #[test]
    fn chevron_takes_a_slot_when_items_overflow() {
        let plan = plan_overflow(10, 4);
        assert_eq!(
            plan,
            OverflowPlan {
                visible: 3,
                overflow: 7,
                chevron: true
            }
        );
        assert_eq!(plan.visible + plan.overflow, 10);
        assert!(plan.visible + usize::from(plan.chevron) <= 4);
    }

    #[test]
    fn zero_slots_has_no_room_for_a_chevron() {
        let plan = plan_overflow(2, 0);
        assert_eq!(
            plan,
            OverflowPlan {
                visible: 0,
                overflow: 2,
                chevron: false
            }
        );
        assert_eq!(plan.visible + usize::from(plan.chevron), 0);
    }

    #[test]
    fn one_slot_with_overflow_shows_only_chevron() {
        assert_eq!(
            plan_overflow(5, 1),
            OverflowPlan {
                visible: 0,
                overflow: 5,
                chevron: true
            }
        );
    }

    #[test]
    fn the_slot_invariant_holds_for_every_shape() {
        for max_slots in 0..=8 {
            for total in 0..=12 {
                let plan = plan_overflow(total, max_slots);
                assert!(
                    plan.visible + usize::from(plan.chevron) <= max_slots,
                    "total {total} max_slots {max_slots} produced {plan:?}"
                );
                assert_eq!(plan.visible + plan.overflow, total);
                assert_eq!(plan.chevron, plan.overflow > 0 && max_slots > 0);
            }
        }
    }
}
